import { paramsJson, parseParamsJson } from "@grafeo-db/ui";
import type {
  QueryRequest,
  QueryResponse,
  TransactionResponse,
  HealthResponse,
  ListDatabasesResponse,
  DatabaseSummary,
  DatabaseInfoResponse,
  DatabaseStatsResponse,
  DatabaseSchemaResponse,
  CreateDatabaseRequest,
  SystemResources,
  WalStatusInfo,
  ValidationInfo,
  BackupEntry,
  StorageTiersResponse,
  ReloadEligibleResponse,
  TokenResponse,
  CreateTokenRequest,
} from "../types/api";
import { readStored, removeStored, writeStored } from "../storage";

export class GrafeoApiError extends Error {
  constructor(
    public status: number,
    public detail: string,
    /** The server's error code (`error` in the body), when it sent one. */
    public code?: string,
    /** Whether the server explained the error (`detail` in the body). */
    public explained = false,
  ) {
    super(detail);
    this.name = "GrafeoApiError";
  }
}

/** Refusals about the address the Studio was opened on, not the account: their detail names the flag that fixes them. */
const ADDRESS_REFUSALS = new Set(["untrusted_host", "cross_site_request"]);

/** Why the server refused a request, when it did: not signed in (401) or no access (403). */
export type RefusedKind = "unauthenticated" | "forbidden";

/**
 * The refusal behind an API error, or null for any other failure, so a view
 * shows "not signed in" or "no access" instead of empty data (#90).
 *
 * A refusal for the address (an untrusted host name, a cross-site request) and
 * a 401 the server explains (no login offered on this name) are failures
 * instead: the view shows the server's detail, which says how to fix it.
 */
export function refusedKind(err: unknown): RefusedKind | null {
  if (!(err instanceof GrafeoApiError)) return null;
  if (err.code && ADDRESS_REFUSALS.has(err.code)) return null;
  if (err.status === 401) return err.explained ? null : "unauthenticated";
  if (err.status === 403) return "forbidden";
  return null;
}

const TOKEN_KEY = "grafeo-studio-token";

/** The API token the Studio signed in with: kept for this browser tab's session only, never in localStorage or a URL. */
let authToken: string | null = readStored(TOKEN_KEY, "session");

/** Set a Bearer token for all subsequent API requests, kept for the tab's session. Pass null to clear. */
export function setAuthToken(token: string | null): void {
  authToken = token;
  if (token) writeStored(TOKEN_KEY, token, "session");
  else removeStored(TOKEN_KEY, "session");
}

export function hasAuthToken(): boolean {
  return authToken !== null;
}

let unauthenticated: (() => void) | null = null;

/** Called on every 401 the server does not explain, so the Studio can ask for a token. */
export function onUnauthenticated(listener: (() => void) | null): void {
  unauthenticated = listener;
}

/** A fetch with the Studio's headers, throwing a `GrafeoApiError` for an answer that is not ok. */
async function call(path: string, options: RequestInit = {}): Promise<Response> {
  const headers: Record<string, string> = {
    "Content-Type": "application/json",
    // Says the call is the Studio's own, so a refusal carries the Basic challenge the browser answers with its login
    // (#90). Browsers send fetch metadata only to HTTPS or localhost; on a plain-HTTP address this header is the sign.
    "X-Grafeo-Studio": "1",
    ...options.headers as Record<string, string>,
  };
  const sentWith = authToken;
  if (sentWith && !headers["Authorization"]) {
    headers["Authorization"] = `Bearer ${sentWith}`;
  }
  const res = await fetch(path, { ...options, headers });
  if (!res.ok) {
    const body: { error?: unknown; detail?: unknown } = await res.json().catch(() => ({}));
    const detail = typeof body.detail === "string" && body.detail ? body.detail : null;
    // A refusal of a call sent before the sign-in says nothing about the token held now
    if (res.status === 401 && detail === null && sentWith === authToken) unauthenticated?.();
    // HTTP/2 has no reason phrase, so the status code is the last resort.
    const fallback = res.statusText || `HTTP ${res.status}`;
    throw new GrafeoApiError(
      res.status,
      detail ?? fallback,
      typeof body.error === "string" ? body.error : undefined,
      detail !== null,
    );
  }
  return res;
}

async function request<T>(
  path: string,
  options: RequestInit = {},
  /** Reads the body's text; JSON.parse unless the endpoint needs more. */
  read: (text: string) => unknown = JSON.parse,
): Promise<T> {
  const res = await call(path, options);
  // 204 No Content and any other empty body: don't try to parse JSON.
  // Endpoints like POST /admin/{db}/restore/epoch return 204 on success;
  // calling res.json() on an empty body throws SyntaxError and the call
  // site treats the successful restore as a failure.
  if (res.status === 204 || res.headers.get("content-length") === "0") {
    return undefined as T;
  }
  return read(await res.text()) as T;
}

export const api = {
  health: () => request<HealthResponse>("/health"),

  /** Whether the server takes `token`: any answer but a 401 means it does (a 403 only limits what it may do). */
  checkToken: (token: string) =>
    call("/db", { headers: { Authorization: `Bearer ${token}` } }).then(
      () => true,
      (err: unknown) => {
        if (err instanceof GrafeoApiError && err.status === 403) return true;
        if (err instanceof GrafeoApiError && err.status === 401) return false;
        throw err;
      },
    ),

  // `paramsJson` writes a parameter's bigint (an integer past 2^53) as its digits, where `JSON.stringify` throws, and
  // `parseParamsJson` reads a result's integer past 2^53 as a bigint, where `res.json()` would round it
  query: (body: QueryRequest) =>
    request<QueryResponse>(
      "/query",
      {
        method: "POST",
        body: paramsJson(body),
      },
      parseParamsJson,
    ),

  cypher: (body: QueryRequest) =>
    request<QueryResponse>("/cypher", {
      method: "POST",
      body: JSON.stringify(body),
    }),

  graphql: (body: QueryRequest) =>
    request<QueryResponse>("/graphql", {
      method: "POST",
      body: JSON.stringify(body),
    }),

  gremlin: (body: QueryRequest) =>
    request<QueryResponse>("/gremlin", {
      method: "POST",
      body: JSON.stringify(body),
    }),

  sparql: (body: QueryRequest) =>
    request<QueryResponse>("/sparql", {
      method: "POST",
      body: JSON.stringify(body),
    }),

  tx: {
    begin: (database?: string) =>
      request<TransactionResponse>("/tx/begin", {
        method: "POST",
        body: database ? JSON.stringify({ database }) : undefined,
      }),

    query: (sessionId: string, body: QueryRequest) =>
      request<QueryResponse>("/tx/query", {
        method: "POST",
        headers: { "X-Session-Id": sessionId },
        body: JSON.stringify(body),
      }),

    commit: (sessionId: string) =>
      request<TransactionResponse>("/tx/commit", {
        method: "POST",
        headers: { "X-Session-Id": sessionId },
      }),

    rollback: (sessionId: string) =>
      request<TransactionResponse>("/tx/rollback", {
        method: "POST",
        headers: { "X-Session-Id": sessionId },
      }),
  },

  db: {
    list: () => request<ListDatabasesResponse>("/db"),

    create: (req: CreateDatabaseRequest) =>
      request<DatabaseSummary>("/db", {
        method: "POST",
        body: JSON.stringify(req),
      }),

    delete: (name: string) =>
      request<{ deleted: string }>(`/db/${encodeURIComponent(name)}`, {
        method: "DELETE",
      }),

    info: (name: string) =>
      request<DatabaseInfoResponse>(`/db/${encodeURIComponent(name)}`),

    stats: (name: string) =>
      request<DatabaseStatsResponse>(`/db/${encodeURIComponent(name)}/stats`),

    schema: (name: string) =>
      request<DatabaseSchemaResponse>(`/db/${encodeURIComponent(name)}/schema`),
  },

  system: {
    resources: () => request<SystemResources>("/system/resources"),
  },

  admin: {
    stats: (db: string) =>
      request<DatabaseStatsResponse>(`/admin/${encodeURIComponent(db)}/stats`),

    walStatus: (db: string) =>
      request<WalStatusInfo>(`/admin/${encodeURIComponent(db)}/wal`),

    memory: (db: string) =>
      request<Record<string, unknown>>(`/admin/${encodeURIComponent(db)}/memory`),

    validate: (db: string) =>
      request<ValidationInfo>(`/admin/${encodeURIComponent(db)}/validate`),

    checkpoint: (db: string) =>
      request<{ success: boolean }>(`/admin/${encodeURIComponent(db)}/wal/checkpoint`, {
        method: "POST",
      }),

    storageTiers: (db: string) =>
      request<StorageTiersResponse>(
        `/admin/${encodeURIComponent(db)}/storage-tiers`,
      ),

    reloadEligible: (db: string, targetFraction?: number) =>
      request<ReloadEligibleResponse>(
        `/admin/${encodeURIComponent(db)}/reload-eligible`,
        {
          method: "POST",
          body: JSON.stringify(
            targetFraction === undefined ? {} : { target_fraction: targetFraction },
          ),
        },
      ),
  },

  backup: {
    create: (db: string, label?: string) =>
      request<BackupEntry>(`/admin/${encodeURIComponent(db)}/backup`, {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify(label ? { label } : {}),
      }),

    // Kept wired for future re-enablement; currently not surfaced in the UI.
    // Engine 0.5.37's do_backup_incremental() always returns "no new WAL
    // records since last backup" even when the WAL has clearly advanced
    // (grafeo-engine issue filed separately). Flip the Incremental toggle
    // back on in CreateBackupDialog once that lands.
    createIncremental: (db: string) =>
      request<BackupEntry>(
        `/admin/${encodeURIComponent(db)}/backup/incremental`,
        { method: "POST" },
      ),

    list: (db: string) =>
      request<BackupEntry[]>(`/admin/${encodeURIComponent(db)}/backups`),

    listAll: () => request<BackupEntry[]>("/backups"),

    restore: (targetDb: string, backup: string, sourceDb?: string) =>
      request<{ restored: boolean }>(
        `/admin/${encodeURIComponent(targetDb)}/restore`,
        {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify(
            sourceDb ? { backup, source_db: sourceDb } : { backup },
          ),
        },
      ),

    restoreToEpoch: (db: string, epoch: number) =>
      request<null>(`/admin/${encodeURIComponent(db)}/restore/epoch`, {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ epoch }),
      }),

    remove: (db: string, filename: string) =>
      request<{ deleted: boolean }>(
        `/admin/${encodeURIComponent(db)}/backups/${encodeURIComponent(filename)}`,
        { method: "DELETE" },
      ),

    downloadUrl: (db: string, filename: string) =>
      `/admin/${encodeURIComponent(db)}/backups/download/${encodeURIComponent(filename)}`,

    /**
     * Saves a backup file through fetch, so it goes out with the API calls' headers (a token, the Studio's marker that
     * earns the Basic challenge); a plain link's navigation carries neither.
     */
    download: async (db: string, filename: string) => {
      // shortcut: the whole file is held in memory as a blob before it is saved, which a backup of a few hundred MB
      // strains; when backups grow that large, stream it (a short-lived download URL the server signs) instead.
      const blob = await (await call(api.backup.downloadUrl(db, filename))).blob();
      const href = URL.createObjectURL(blob);
      const link = document.createElement("a");
      link.href = href;
      link.download = filename;
      document.body.append(link);
      link.click();
      link.remove();
      // The browser reads the blob after this task; revoked at once, the download could fail.
      setTimeout(() => URL.revokeObjectURL(href), 0);
    },
  },

  tokens: {
    list: () => request<TokenResponse[]>("/admin/tokens"),

    create: (req: CreateTokenRequest) =>
      request<TokenResponse>("/admin/tokens", {
        method: "POST",
        body: JSON.stringify(req),
      }),

    get: (id: string) =>
      request<TokenResponse>(`/admin/tokens/${encodeURIComponent(id)}`),

    delete: (id: string) =>
      request<{ deleted: boolean }>(`/admin/tokens/${encodeURIComponent(id)}`, {
        method: "DELETE",
      }),
  },
};
