# Browser sessions

`BrowserSessionAdapter<Connection>` implements the existing `DesktopAdapter`
interface for a `tokio_tungstenite::WebSocketStream<S>`, where `S` is a Tokio
`AsyncRead + AsyncWrite + Unpin + Send + Sync` transport. Its adapter ID is
`browser.session` and its observation type is `BrowserActivity`.

This implements [#58](https://github.com/1984-Technologies/TimeTracker/issues/58).
The parent `BrowserAdapterManager` owns the loopback listener and all connection
and session tasks. The desktop client starts it after device registration and
provides show/copy/replace pairing actions in its window. The default listener is
`127.0.0.1:50052`; `TIMETRACKER_BROWSER_ADDR` can override it. A token replacement
cancels both live sessions and pending authentication before accepting the new token.
Only extension origins are allowed; `TIMETRACKER_BROWSER_ORIGINS` can restrict them
to an exact comma-separated list. At most 64 connections are admitted, and both
HTTP upgrade and hello stages have five-second timeouts.

## Manager handoff

1. Upgrade the accepted socket using `browser::websocket_config()` with
   `tokio_tungstenite::accept_hdr_async_with_config`. The manager checks the
   configured extension-origin allowlist during the upgrade.
2. Authenticate the `hello` pairing token, validate the v1 source identity, and
   send `ready` on that same socket. Authentication and credential persistence
   belong to the manager. Never pass an unauthenticated socket to the adapter.
3. Construct `BrowserSessionAdapter::new(source_id, socket)`, then move it into
   an owned `tokio::spawn` task that calls `adapter.run(output, shutdown).await`.
   Pass the existing bounded `mpsc::Sender<AdapterOutput>` used by
   `ClientEventService::record_outputs` and the collection shutdown receiver.
4. On completion, drop the adapter/socket and join the task. Record session
   errors without propagating them out of the parent listener or other sessions.
   The manager owns connection replacement and task tracking by source.

Tokio-tungstenite fixes transport limits at socket creation. The helper limits
each frame and each complete, reassembled message to 65,536 bytes, with a 4 KiB
read buffer and a 128 KiB maximum write buffer. `probe` and `run` reject handoffs
with an invalid source or looser message/frame/write limits. `probe` checks the
handoff configuration; runtime heartbeat checks establish ongoing liveness.

The source is a pair of hyphenated UUID strings, `<profile UUID>/<session UUID>`.
Every event must match the authenticated source exactly. The adapter does not
perform a second handshake; `hello` and `ready` are invalid during collection.

## Event messages

After `ready`, send one JSON object per UTF-8 WebSocket text message:

```json
{
  "v": 1,
  "type": "event",
  "source_id": "11111111-1111-4111-8111-111111111111/22222222-2222-4222-8222-222222222222",
  "occurred_at_ms": 1796119200123,
  "event": {
    "kind": "active_tab_changed",
    "window_id": 3,
    "tab_id": 17,
    "title": "Rust documentation",
    "domain": "doc.rust-lang.org"
  }
}
```

| Event kind | Required fields | Optional fields | Observation |
| --- | --- | --- | --- |
| `active_tab_changed` | `window_id`, `tab_id` | `title`, `domain` | `ActiveBrowserTabChanged` |
| `active_tab_title_changed` | `window_id`, `tab_id` | `title`, `domain` | `ActiveBrowserTabTitleChanged` |
| `window_focus_changed` with `focused: true` | `focused`, non-null `window_id` | None | `BrowserWindowFocusChanged` |
| `window_focus_changed` with `focused: false` | `focused` | `window_id`, omitted or null | `BrowserWindowFocusChanged { window_id: None, focused: false }` |

Window/tab IDs are integers in `0..=9007199254740991`. Titles are optional
strings: omission or JSON null maps to `None`, and an empty string remains
`Some("")`. Incompatible or unknown fields are rejected, including tab/title
fields on focus events, `focused` on tab events, and full URL fields. Domains contain only the normalized HTTP(S) hostname,
without the path, query, fragment, credentials, or port. A domain change emits
a metadata update, including when title collection is disabled.

`occurred_at_ms` is an integer Unix-millisecond timestamp, decoded explicitly.
It must be JavaScript-safe, representable by the model, and convertible to the
existing gRPC signed `i64` Unix-nanosecond field. Consequently the supported
millisecond range is `-9223372036854..=9223372036854`. The observation preserves
the supplied time with millisecond precision; it is not replaced by receipt time.

Only `AdapterOutput::Observation` enters the intake. The existing client service
assigns event/installation IDs, and the existing uploader serializes browser
observations into gRPC. The extension supplies no backend credentials.

## Heartbeats, errors, and shutdown

Both peers may send an application heartbeat:

```json
{"v":1,"type":"ping","id":"heartbeat-1"}
```

The receiver echoes the exact nonempty string ID:

```json
{"v":1,"type":"pong","id":"heartbeat-1"}
```

The adapter sends a JSON ping every 15 seconds and requires a matching JSON pong
within 10 seconds after the ping is written. Other traffic, WebSocket control
pongs, and unmatched JSON pongs do not satisfy that check. Each socket write or
control flush is limited to 2 seconds. RFC 6455 ping/close replies are handled
separately by the WebSocket library.

Protocol failures receive a best-effort `error` and close frame, then end only
that adapter's task:

```json
{"v":1,"type":"error","code":"invalid_message","message":"Invalid browser message shape."}
```

| Code | Meaning |
| --- | --- |
| `invalid_message` | Malformed JSON, wrong version/source, unsupported message, invalid fields or non-text data |
| `message_too_large` | Frame or reassembled message exceeds 64 KiB |
| `heartbeat_timeout` | Matching application pong did not arrive within its deadline |

Transport failures and a peer's structured `error` end the session with a local
error. Peer JSON, error text, titles, and tokens are never reflected in local
error messages. `invalid_token` belongs to the manager's authentication stage.

Delivery is best effort. Valid events use `try_send`; a full bounded intake drops
the current event immediately. There are no event replies, replay buffers,
deduplication, sequence counters, or gap recovery. Identical live messages are
forwarded independently. Application heartbeats continue while intake is full.

Collection shutdown, disappearance of the shutdown sender, or closure of the
output receiver stops the adapter, including while a socket write is blocked.
No observation drain or delivery retry delays shutdown. The owned task must
drop its adapter when it returns so the underlying connection is released.

A matching application pong also records a `BrowserActivity` sensor heartbeat
for the installation. A listening port alone does not count as a live browser
sensor. Other desktop adapters send heartbeats every 30 seconds while available.
The dashboard groups heartbeats by output type and treats them as stale after
90 seconds.

## Local tab embeddings

Open the paired extension's settings and enable **Use local embeddings**.
The desktop client downloads EmbeddingGemma 2 Q8_0 and its native llama.cpp
runtime on first use (about 335 MB on Linux x64). It verifies the downloads and
caches the files under `embeddings/` in the client's state directory. After
setup, inference runs locally and works offline. Turn the setting off to stop
embedding new observations and leave the files available for future use.
While a paired browser has embeddings enabled and ready, the client also
embeds desktop app IDs and any window titles supplied by the OS adapter.

The input contains the hostname and the page title when title collection is
enabled. The backend receives a 768-element normalized fixed-point vector
alongside the usual tab metadata. Tab collection continues while the model
loads or when inference is unavailable. A compatible manually managed
loopback model server can still be selected with
`TIMETRACKER_EMBEDDINGS_URL=http://127.0.0.1:9931` on the desktop client.
The extension toggle also controls inference with this override.

The CPU benchmark uses 24 synthetic English and Russian titles with four
inference threads. Accuracy is the closest centroid before production
confidence thresholds. This is a small comparison of the two models.

| Model | Download | Median per title | English | Russian |
| --- | ---: | ---: | ---: | ---: |
| EmbeddingGemma 2 Q8_0 | 310 MB | 96 ms | 11/12 | 11/12 |
| MiniLM L6 v2 Q8_0 | 25 MB | 14 ms | 11/12 | 3/12 |

The managed runtime currently uses CPU inference.

The dashboard defaults to **Embeddings**. The backend applies a bundled
multinomial logistic regression head to the Gemma vector. Missing vectors and
scores below the confidence threshold stay uncategorized. Select **Rule-based**
to classify with the app, domain, and title rules instead. The selected mode
controls both the activity timeline and the report totals. Previously recorded
Gemma vectors use the same input format.

The head was trained with content from
[tshasan/multi-label-web-categorization](https://huggingface.co/datasets/tshasan/multi-label-web-categorization)
under [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/). Its automated
page-topic labels were mapped to activity categories and used as approximate
labels. The training sample contains 649 English/Russian pages. The separate
validation and test splits have 231 and 213 pages, respectively, with no shared
registrable domains. The 28 hand-labeled public pages come from domains excluded
from all three splits.

Logistic regression scored 0.730 macro F1 on the corpus test split. A
32-unit neural head scored 0.682. The deployed logistic threshold of 0.70
targets at least 95% precision on assigned activity labels on the validation
split. On the hand-labeled pages, the deployed head correctly assigned 11 of 20
activity pages, kept all eight neutral pages uncategorized, and assigned one
incorrect activity label. The previous centroid classifier correctly assigned
three activity pages with no incorrect labels.

The independent page manifest is
`crates/backend/tools/activity_head_eval_pages.json`. Centroids remain
available as the offline benchmark baseline.

### Correcting tab activity

Click a browser tab or desktop application interval in the timeline, choose an activity label, and save
the correction. The correction takes effect in the report immediately. Select
the interval again to change or undo it. Corrections are tied to the source
observation so they survive zooming and changes to the report date range.

Once a user has at least eight distinct corrected embeddings spanning two
categories, analytics fits a personal logistic head regularized toward the
shared head. In Embeddings mode, personal predictions with confidence of at
least 0.65 take precedence over the shared prediction. Saved corrections
override either classifier. The shared head still uses 0.70. Corrections without an embedding still affect the selected
tab activity and total time but supply no training data.
