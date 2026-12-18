import type { ExtensionApi } from "./browser";
import { connectionPort, DEFAULT_PORT, pairingToken, type Settings } from "./protocol";

export interface Identity {
  sourceId: string;
  blockedRevision?: string;
}

export async function loadIdentity(api: ExtensionApi): Promise<Identity> {
  const local = await api.storage.local.get(["profileId", "blockedRevision"]);
  const session = await api.storage.session.get("sessionId");
  const profileId = typeof local.profileId === "string" ? local.profileId : crypto.randomUUID();
  const sessionId = typeof session.sessionId === "string" ? session.sessionId : crypto.randomUUID();
  await api.storage.local.set({ profileId });
  await api.storage.session.set({ sessionId });
  return {
    sourceId: `${profileId}/${sessionId}`,
    blockedRevision: typeof local.blockedRevision === "string" ? local.blockedRevision : undefined,
  };
}

export async function loadSettings(api: ExtensionApi): Promise<Settings> {
  const { settings } = await api.storage.local.get("settings");
  const stored = settings as Partial<Settings> | undefined;
  let token: string | undefined;
  let port = DEFAULT_PORT;
  try { if (stored?.token !== undefined) token = pairingToken(stored.token); } catch { /* Treat corrupt credentials as unpaired. */ }
  try { if (stored?.port !== undefined) port = connectionPort(stored.port); } catch { /* Use the default. */ }
  return {
    token,
    port,
    collectTitles: stored?.collectTitles === true,
    embeddings: stored?.embeddings === true,
    revision: typeof stored?.revision === "string" ? stored.revision : crypto.randomUUID(),
  };
}
