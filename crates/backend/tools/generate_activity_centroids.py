"""Regenerate activity centroids with the local text-only EmbeddingGemma 2 runner."""

import json
import math
import sys
from pathlib import Path
from urllib.request import Request, build_opener, ProxyHandler


EXAMPLES = [
    [
        ("developer.mozilla.org", "JavaScript typed arrays reference"),
        ("docs.rs", "Tokio runtime API documentation"),
        ("gitlab.com", "Review implementation and failing integration tests"),
        ("company.example", "Draft product specification and acceptance criteria"),
        ("wiki.example", "Debugging database connection timeouts in production"),
        ("overleaf.com", "Edit research paper bibliography and methods section"),
    ],
    [
        ("teams.microsoft.com", "Project standup meeting and team chat"),
        ("mail.google.com", "Inbox reply to a colleague about tomorrow's review"),
        ("chat.example", "Direct messages with product team"),
        ("meet.google.com", "Join the scheduled video conference"),
        ("calendar.example", "Schedule a meeting and send invitations"),
        ("workplace.example", "Team announcements and discussion thread"),
    ],
    [
        ("twitch.tv", "Watch a live stream of a video game"),
        ("reddit.com", "Funny memes and viral entertainment posts"),
        ("youtube.com", "Watch music videos and celebrity gossip"),
        ("streaming.example", "Browse episodes of a comedy television series"),
        ("sports.example", "Watch football highlights and sports commentary"),
        ("shop.example", "Browse sneakers and personal shopping deals"),
    ],
    [
        ("example.org", "Home page"),
        ("company.example", "Sign in to continue"),
        ("search.example", "Search results"),
        ("news.example", "Local information and general news headlines"),
        ("portal.example", "Privacy policy and terms of service"),
        ("forms.example", "Enter account settings"),
    ],
]


def normalize(vector):
    norm = math.sqrt(sum(value * value for value in vector))
    if len(vector) != 768 or not math.isfinite(norm) or norm == 0:
        raise ValueError("Expected a nonzero 768-dimensional embedding")
    return [value / norm for value in vector]


def centroid(examples, endpoint):
    prompts = [
        f"task: classification | query: Website: {domain}\nPage title: {title}"
        for domain, title in examples
    ]
    request = Request(endpoint, data=json.dumps({
        "model": "embeddinggemma-2",
        "input": prompts,
    }).encode(), headers={"Content-Type": "application/json"})
    with build_opener(ProxyHandler({})).open(request, timeout=60) as response:
        result = json.load(response)

    if result["model"] != "embeddinggemma-2" or len(result["data"]) != len(examples):
        raise ValueError("Unexpected embedding model or response shape")
    vectors = [normalize(item["embedding"]) for item in result["data"]]
    return [round(value * 32767) for value in normalize([sum(column) for column in zip(*vectors)])]


def main():
    port = int(sys.argv[1]) if len(sys.argv) > 1 else 9931
    endpoint = f"http://127.0.0.1:{port}/v1/embeddings"
    centroids = [centroid(group, endpoint) for group in EXAMPLES]
    destination = Path(__file__).resolve().parents[1] / "src/analytics/activity_centroids.json"
    rows = ",\n".join("  " + json.dumps(row, separators=(",", ":")) for row in centroids)
    destination.write_text("[\n" + rows + "\n]\n")


if __name__ == "__main__":
    main()
