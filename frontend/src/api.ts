import { config } from "./config";
import { clearSession, sessionSignal, type SessionInfo } from "./session";
import type {
  AnalyticsReport,
  ClassifierMode,
  TabLabel,
  TabObservation,
  TeamOverviewReport,
  UserAction,
  UserRoleBenchmark,
  UserSummary,
} from "./types";

export interface AdminAccount { id: string; username: string }
export interface DeviceSummary { device_id: string; user_id: string }
export interface Enrollment { device_id: string; credential_hash: string }
export class ApiError extends Error {
  constructor(public status: number, message: string) { super(message); }
}

export async function request<T>(path: string, signal?: AbortSignal, method = "GET", body?: unknown, authenticated = true): Promise<T> {
  const session = sessionSignal();
  const headers: Record<string, string> = { Accept: "application/json" };
  if (body !== undefined) headers["Content-Type"] = "application/json";
  const response = await fetch(`${config.apiBaseUrl}${path}`, {
    method, headers, credentials: "include", signal: authenticated ? AbortSignal.any([session, ...(signal ? [signal] : [])]) : signal,
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  if (!response.ok) {
    if (response.status === 401 && authenticated && session === sessionSignal() && !signal?.aborted) clearSession();
    const error = await response.json().catch(() => null) as { message?: string } | null;
    throw new ApiError(response.status, error?.message || `Request failed with status ${response.status}`);
  }
  if (authenticated) session.throwIfAborted();
  if (response.status === 204) return undefined as T;
  const value = await response.json() as T;
  if (authenticated) session.throwIfAborted();
  return value;
}
export const login = (username: string, password: string) => request<SessionInfo>("/api/auth/session", undefined, "POST", { username, password }, false);
export const restoreSession = (signal: AbortSignal) => request<SessionInfo>("/api/auth/session", signal);

export async function logout() {
  await request<void>("/api/auth/logout", undefined, "POST", undefined, false);
  clearSession();
}
export const currentAdmin = (signal?: AbortSignal) => request<AdminAccount>("/api/auth/me", signal);
export const getAdmins = (signal?: AbortSignal) => request<AdminAccount[]>("/api/admins", signal);
export const createAdmin = (username: string, password: string) => request<AdminAccount>("/api/admins", undefined, "POST", { username, password });
export const changePassword = (id: string, password: string) => request<void>(`/api/admins/${encodeURIComponent(id)}`, undefined, "PATCH", { password });
export const getDevices = (signal?: AbortSignal) => request<DeviceSummary[]>("/api/devices", signal);
export const approveDevice = (enrollment: Enrollment, user_id: string) => request<DeviceSummary>("/api/devices", undefined, "POST", { ...enrollment, user_id });
export const createUser = (name: string) => request<UserSummary>("/users", undefined, "POST", { name });
export function getUsers(signal?: AbortSignal): Promise<UserSummary[]> {
  return request<UserSummary[]>("/users", signal);
}

export function updateUserRole(userId: string, role: string | null): Promise<UserSummary> {
  return request<UserSummary>(
    `/users/${encodeURIComponent(userId)}/role`,
    undefined,
    "PATCH",
    { role },
  );
}

export function getTeamOverview(
  query: ActionsQuery & { boundaries?: number[]; classifier: ClassifierMode },
  signal?: AbortSignal,
): Promise<TeamOverviewReport> {
  const params = new URLSearchParams({
    start: query.start,
    end: query.end,
    classifier: query.classifier,
  });
  if (query.boundaries?.length) {
    params.set("boundaries", query.boundaries.join(","));
  }
  return request<TeamOverviewReport>(`/api/team/overview?${params.toString()}`, signal);
}

export function getUserRoleBenchmark(
  userId: string,
  query: ActionsQuery,
  classifier: ClassifierMode,
  signal?: AbortSignal,
): Promise<UserRoleBenchmark> {
  const params = new URLSearchParams({
    start: query.start,
    end: query.end,
    classifier,
  });
  return request<UserRoleBenchmark>(
    `/users/${encodeURIComponent(userId)}/role-benchmark?${params.toString()}`,
    signal,
  );
}

export interface ActionsQuery {
  start: string;
  end: string;
}

interface ActionsPage {
  items: UserAction[];
  total: number;
}

const ACTIONS_PAGE_LIMIT = 1000;
const ACTIONS_FETCH_CONCURRENCY = 4;

export async function getUserActions(
  userId: string,
  query: ActionsQuery,
  signal?: AbortSignal,
): Promise<UserAction[]> {
  const baseUrl = `/users/${encodeURIComponent(userId)}/actions`;
  const fetchPage = (offset: number) => {
    const params = new URLSearchParams({
      start: query.start,
      end: query.end,
      limit: String(ACTIONS_PAGE_LIMIT),
      offset: String(offset),
    });
    return request<ActionsPage | UserAction[]>(`${baseUrl}?${params.toString()}`, signal);
  };

  const first = await fetchPage(0);
  // The mock API returns an unpaginated array.
  if (Array.isArray(first)) return first;
  if (first.items.length === 0 || first.items.length >= first.total) {
    return first.items;
  }

  const actions: UserAction[] = [...first.items];
  const step = first.items.length;
  const offsets: number[] = [];
  for (let offset = step; offset < first.total; offset += step) {
    offsets.push(offset);
  }

  const results = new Array<ActionsPage>(offsets.length);
  let nextIndex = 0;
  const workerCount = Math.min(ACTIONS_FETCH_CONCURRENCY, offsets.length);
  await Promise.all(
    Array.from({ length: workerCount }, async () => {
      while (nextIndex < offsets.length) {
        const current = nextIndex++;
        const page = await fetchPage(offsets[current]);
        if (Array.isArray(page)) {
          results[current] = { items: page, total: page.length };
        } else {
          results[current] = page;
        }
      }
    }),
  );

  let maxTotal = first.total;
  let stoppedEarly = false;
  for (const page of results) {
    if (page.total > maxTotal) maxTotal = page.total;
    if (page.items.length === 0) {
      stoppedEarly = true;
      break;
    }
    actions.push(...page.items);
  }

  while (!stoppedEarly && actions.length < maxTotal) {
    const page = await fetchPage(actions.length);
    if (Array.isArray(page)) return page;
    if (page.total > maxTotal) maxTotal = page.total;
    if (page.items.length === 0) break;
    actions.push(...page.items);
  }

  return actions;
}

export interface AnalyticsQuery extends ActionsQuery {
  excludeDeviceIds?: string[];
}

export function getUserAnalytics(
    userId: string,
    query: AnalyticsQuery,
    classifier: ClassifierMode,
    signal?: AbortSignal,
): Promise<AnalyticsReport> {
  const params = new URLSearchParams({
    start: query.start,
    end: query.end,
    classifier,
  });
  if (query.excludeDeviceIds?.length) params.set("exclude_device_ids", query.excludeDeviceIds.join(","));

  return request<AnalyticsReport>(
      `/users/${encodeURIComponent(userId)}/analytics?${params.toString()}`,
      signal,
  );
}
/** Returns active milliseconds for each consecutive pair of UTC millisecond boundaries. */
export function getDailyWork(userId: string, boundaries: number[], excludeDeviceIds: string[], signal?: AbortSignal): Promise<number[]> {
  const params = new URLSearchParams({ boundaries: boundaries.join(",") });
  if (excludeDeviceIds.length) params.set("exclude_device_ids", excludeDeviceIds.join(","));
  return request<number[]>(`/users/${encodeURIComponent(userId)}/daily-work?${params}`, signal);
}

export function setTabCorrection(userId: string, observation: TabObservation, label: TabLabel | null) {
  return request<void>(`/users/${encodeURIComponent(userId)}/analytics/tab-correction`, undefined, "PATCH", { observation, label });
}


export function setAppRule(userId: string, appId: string, label: TabLabel | null) {
  return request<void>(`/users/${encodeURIComponent(userId)}/analytics/app-rule`, undefined, "PATCH", { app_id: appId, label });
}
