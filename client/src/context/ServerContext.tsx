import { createContext, useCallback, useContext, useEffect, useMemo, useState, type ReactNode } from "react";
import { api, GrafeoApiError, hasAuthToken, onUnauthenticated, setAuthToken } from "../api/client";
import type { RefusedKind } from "../api/client";
import { settle, useLoaded } from "../hooks/useLoaded";
import type { DatabaseSchemaResponse, DatabaseSummary, HealthResponse, TokenResponse } from "../types/api";
import { readStored, writeStored } from "../storage";

const DB_KEY = "grafeo-current-database";
const HEALTH_POLL_MS = 15_000;

/** A request's state: not answered yet, answered, refused (401/403), or failed otherwise. */
export type Loaded<T> =
  | { state: "loading" }
  | { state: "ready"; data: T }
  | { state: "refused"; refused: RefusedKind }
  | { state: "failed"; message: string };

export interface ServerContextValue {
  /** The server's health, or null while it has not answered (or cannot be reached). */
  health: HealthResponse | null;
  reachable: boolean | null;
  databases: Loaded<DatabaseSummary[]>;
  refreshDatabases(): void;
  /** Drops a deleted database from the list at once, so nothing asks for it before the new list arrives. */
  forgetDatabase(name: string): void;
  /** The database queries run on. */
  activeDatabase: string;
  selectDatabase(name: string): void;
  /** The active database's graph model, lower case as the server names it (`lpg`, `rdf`). */
  activeModel: string;
  schema: Loaded<DatabaseSchemaResponse>;
  refreshSchema(): void;
  /**
   * The managed API tokens: `null` when the server keeps none (no credentials, or no --data-dir or
   * --token-store-path), so token management does not apply.
   */
  tokens: Loaded<TokenResponse[] | null>;
  refreshTokens(): void;
  /**
   * The token sign-in: on a server that takes tokens and offers no Basic login, `needed` while no token is held or
   * the server refused the one held (`expired`), and `signedIn` once a token is held. `waiting` while it is not known
   * yet (no token held, and `/health` has not answered): nothing asks the API meanwhile, so nothing is refused.
   */
  tokenSignIn: { needed: boolean; expired: boolean; signedIn: boolean; waiting: boolean };
  /** Checks `token` with the server and, when it is taken, signs in with it: false when it is not taken. */
  signIn(token: string): Promise<boolean>;
  signOut(): void;
}

/** The token list, or null when the server answers that token management is not configured. */
function listTokens(): Promise<TokenResponse[] | null> {
  return api.tokens.list().catch((err: unknown) => {
    if (err instanceof GrafeoApiError && err.status === 400 && err.detail.includes("token management not configured"))
      return null;
    throw err;
  });
}

const ServerContext = createContext<ServerContextValue | null>(null);

export function ServerProvider({ children }: { children: ReactNode }) {
  const [health, setHealth] = useState<HealthResponse | null>(null);
  const [reachable, setReachable] = useState<boolean | null>(null);
  const [databases, setDatabases] = useState<Loaded<DatabaseSummary[]>>({ state: "loading" });
  const [storedDatabase, setStoredDatabase] = useState(() => readStored(DB_KEY) || "default");
  const [schemaAnswer, setSchemaAnswer] = useState<{ key: string; value: Loaded<DatabaseSchemaResponse> } | null>(null);
  const [schemaTick, setSchemaTick] = useState(0);
  const [databasesTick, setDatabasesTick] = useState(0);
  const [tokenHeld, setTokenHeld] = useState(hasAuthToken);
  const [unauthenticated, setUnauthenticated] = useState(false);

  useEffect(() => {
    onUnauthenticated(() => setUnauthenticated(true));
    return () => onUnauthenticated(null);
  }, []);

  // Databases made, filled or deleted elsewhere show when the Studio is looked at again: no polling. Switching back to
  // the browser tab fires both events, so a second one within a moment is skipped.
  useEffect(() => {
    let last = 0;
    const refresh = () => {
      if (document.visibilityState !== "visible" || Date.now() - last < 1000) return;
      last = Date.now();
      setDatabasesTick((t) => t + 1);
    };
    window.addEventListener("focus", refresh);
    document.addEventListener("visibilitychange", refresh);
    return () => {
      window.removeEventListener("focus", refresh);
      document.removeEventListener("visibilitychange", refresh);
    };
  }, []);

  useEffect(() => {
    let cancelled = false;
    const probe = () =>
      api
        .health()
        .then((h) => {
          if (cancelled) return;
          setHealth(h);
          setReachable(true);
        })
        .catch(() => {
          if (cancelled) return;
          setHealth(null);
          setReachable(false);
        });
    probe();
    const timer = setInterval(probe, HEALTH_POLL_MS);
    return () => {
      cancelled = true;
      clearInterval(timer);
    };
  }, []);

  // A server with credentials but no Basic login takes tokens, which a browser can't send by itself: the Studio asks.
  const takesTokens = health?.auth?.credentials === true && health.auth.basic === false;
  const tokenSignIn = useMemo(
    () => ({
      needed: takesTokens && (!tokenHeld || unauthenticated),
      expired: takesTokens && tokenHeld && unauthenticated,
      signedIn: takesTokens && tokenHeld,
      waiting: !tokenHeld && reachable === null,
    }),
    [takesTokens, tokenHeld, unauthenticated, reachable],
  );
  // The API is asked once a call can get through; a sign-in asks again for everything
  const asking = !tokenSignIn.needed && !tokenSignIn.waiting;

  useEffect(() => {
    if (!asking) return;
    let cancelled = false;
    settle(
      api.db.list().then((res) => res.databases),
      (value) => !cancelled && setDatabases(value),
    );
    return () => {
      cancelled = true;
    };
  }, [databasesTick, asking]);

  // A stored database that no longer exists gives way to the first one listed.
  const activeDatabase =
    databases.state === "ready" &&
    databases.data.length > 0 &&
    !databases.data.some((d) => d.name === storedDatabase)
      ? databases.data[0].name
      : storedDatabase;

  useEffect(() => {
    if (!asking) return;
    let cancelled = false;
    const key = `${activeDatabase}
${schemaTick}`;
    settle(api.db.schema(activeDatabase), (value) => !cancelled && setSchemaAnswer({ key, value }));
    return () => {
      cancelled = true;
    };
  }, [activeDatabase, schemaTick, asking]);
  const schema = useMemo<Loaded<DatabaseSchemaResponse>>(
    () =>
      schemaAnswer && schemaAnswer.key.startsWith(`${activeDatabase}
`) ? schemaAnswer.value : { state: "loading" },
    [schemaAnswer, activeDatabase],
  );

  const selectDatabase = useCallback((name: string) => {
    setStoredDatabase(name);
    writeStored(DB_KEY, name);
  }, []);

  const refreshDatabases = useCallback(() => setDatabasesTick((t) => t + 1), []);
  const forgetDatabase = useCallback((name: string) => {
    setDatabases((prev) => (prev.state === "ready" ? { ...prev, data: prev.data.filter((d) => d.name !== name) } : prev));
    setDatabasesTick((t) => t + 1);
  }, []);
  const refreshSchema = useCallback(() => setSchemaTick((t) => t + 1), []);

  const activeModel = useMemo(() => {
    if (databases.state !== "ready") return "lpg";
    const type = databases.data.find((d) => d.name === activeDatabase)?.database_type ?? "lpg";
    return type.toLowerCase();
  }, [databases, activeDatabase]);

  // The server says whether it keeps tokens, so a server without a token store is not asked (and logs no 400). A server
  // older than 0.6.4 does not say: there only a build with the auth feature has token routes, and the list answers.
  const keepsTokens = health?.auth ? health.auth.token_store : (health?.features?.server?.includes("auth") ?? false);
  const [tokens, refreshTokens] = useLoaded(
    () => (keepsTokens && asking ? listTokens() : Promise.resolve(null)),
    [keepsTokens, asking],
  );

  const signIn = useCallback(async (token: string) => {
    if (!(await api.checkToken(token))) return false;
    setAuthToken(token);
    setTokenHeld(true);
    setUnauthenticated(false);
    return true;
  }, []);
  // A reload drops what this token loaded (results, lists) along with it.
  const signOut = useCallback(() => {
    setAuthToken(null);
    window.location.reload();
  }, []);

  const value = useMemo<ServerContextValue>(
    () => ({
      health,
      reachable,
      databases,
      refreshDatabases,
      forgetDatabase,
      activeDatabase,
      selectDatabase,
      activeModel,
      schema,
      refreshSchema,
      tokens,
      refreshTokens,
      tokenSignIn,
      signIn,
      signOut,
    }),
    [
      health, reachable, databases, refreshDatabases, forgetDatabase, activeDatabase, selectDatabase, activeModel, schema,
      refreshSchema, tokens, refreshTokens, tokenSignIn, signIn, signOut,
    ],
  );
  return <ServerContext.Provider value={value}>{children}</ServerContext.Provider>;
}

export function useServer(): ServerContextValue {
  const ctx = useContext(ServerContext);
  if (!ctx) throw new Error("useServer must be used within ServerProvider");
  return ctx;
}

/** RDF databases run SPARQL (and GQL); every other model runs the property-graph languages. */
export function isRdfModel(model: string): boolean {
  return model === "rdf" || model === "owl-schema" || model === "rdfs-schema";
}
