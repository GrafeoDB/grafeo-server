import { createContext, useCallback, useContext, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import {
  paramsJson,
  parseParamsJson,
  type LanguageId,
  type MainView,
  type QueryResult,
  type QueryTab,
  type Refusal,
} from "@grafeo-db/ui";
import { api, GrafeoApiError, refusedKind } from "../api/client";
import type { QueryRequest, QueryResponse } from "../types/api";
import { toPlan, toQueryResult } from "../adapter/toQueryResult";
import { isRdfModel, useServer } from "./ServerContext";
import { readJson, readStored, removeStored, writeJson, writeStored } from "../storage";

export interface SavedQuery {
  name: string;
  query: string;
  language?: LanguageId;
  /** The parameters as `paramsJson` writes them, so an integer past 2^53 keeps every digit. */
  params?: string;
}

/** Query parameters as grafeo's JSON `params` reads them (plain JSON plus its tags, a bigint past 2^53). */
export type Params = Record<string, unknown>;

export interface HistoryEntry {
  query: string;
  language: string;
  timestamp: number;
}

export interface WorkbenchContextValue {
  tabs: QueryTab[];
  activeTab: QueryTab;
  /** The text of the active tab. */
  text: string;
  setText(text: string): void;
  selectTab(id: string): void;
  addTab(): void;
  closeTab(id: string): void;
  renameTab(id: string, name: string): void;

  /** The active tab's language when the active database runs it, else that model's default. */
  language: LanguageId;
  /** The languages the active database runs, as the server offers them. */
  languages: LanguageId[];
  setLanguage(language: LanguageId): void;

  run(): void;
  /** Explain, when the language has a plan (GQL and Cypher). */
  explain: (() => void) | undefined;
  running: boolean;
  result: QueryResult | null;
  /** The rows as the server sent them, for the JSON view. */
  rawRows: unknown[][] | null;
  error: string | null;
  refused: Refusal | undefined;
  /** The database and language of the last run, for the status bar. */
  lastRun: { database: string; language: LanguageId } | null;

  /** The active tab's parameters, as they last read: the part loads them when it mounts. */
  params: Params;
  /** The parameters part's key: a new one when the tab changes or a saved query loads its parameters. */
  paramsKey: string;
  /** The part's change: null while a row does not read, which holds the run back. */
  setParams(params: Params | null): void;

  mainView: MainView;
  setMainView(view: MainView): void;
  resultsCollapsed: boolean;
  setResultsCollapsed(collapsed: boolean): void;

  history: HistoryEntry[];
  /** Ctrl+Up / Ctrl+Down: the previous or next history entry into the active tab. */
  historyStep(direction: 1 | -1): void;
  saved: SavedQuery[];
  saveQuery(name: string): void;
  removeSaved(index: number): void;
  /**
   * A query from history, the examples or saved queries: into the active tab when it is empty, else a new tab. A saved
   * query's `params` (its text, empty for none) load with it, and its `name` names the tab.
   */
  openQuery(query: string, language?: LanguageId, params?: string, name?: string): void;
}

const WorkbenchContext = createContext<WorkbenchContextValue | null>(null);

const TABS_KEY = "grafeo-editor-tabs";
const SAVED_KEY = "grafeo-saved-queries";
const HISTORY_KEY = "grafeo-query-history";
const MAX_HISTORY = 50;
const tabTextKey = (id: string) => `grafeo-editor-tab-${id}`;
const tabParamsKey = (id: string) => `grafeo-editor-tab-params-${id}`;

const ALL_LANGUAGES: LanguageId[] = ["gql", "cypher", "gremlin", "graphql", "sparql", "sql"];
const LPG_LANGUAGES = new Set<LanguageId>(["gql", "cypher", "gremlin", "graphql", "sql"]);
const RDF_LANGUAGES = new Set<LanguageId>(["gql", "sparql"]);
const EXPLAINABLE = new Set<LanguageId>(["gql", "cypher"]);

/** The server's feature names for the languages, where they differ from the editor's. */
const FEATURE_NAME: Partial<Record<LanguageId, string>> = { sql: "sql-pgq" };

interface TabState {
  tabs: QueryTab[];
  activeTabId: string;
}

function isLanguage(value: unknown): value is LanguageId {
  return typeof value === "string" && (ALL_LANGUAGES as string[]).includes(value);
}

function isTabState(value: unknown): value is TabState {
  if (typeof value !== "object" || value === null) return false;
  const v = value as TabState;
  return (
    Array.isArray(v.tabs) &&
    v.tabs.length > 0 &&
    v.tabs.every((t) => typeof t?.id === "string" && typeof t.name === "string" && isLanguage(t.language)) &&
    v.tabs.some((t) => t.id === v.activeTabId)
  );
}

function isSavedList(value: unknown): value is SavedQuery[] {
  return (
    Array.isArray(value) &&
    value.every(
      (q) => typeof q?.name === "string" && typeof q.query === "string" && (q.params === undefined || typeof q.params === "string"),
    )
  );
}

/** Parameters kept as `paramsJson` text, read back exactly; none when missing or unreadable. */
function readParams(text: string | null | undefined): Params {
  if (!text) return {};
  try {
    const value = parseParamsJson(text);
    return typeof value === "object" && value !== null && !Array.isArray(value) ? (value as Params) : {};
  } catch {
    return {};
  }
}

const PARAMS_NOTE = "A query parameter does not read yet; its row says why.";

function isHistory(value: unknown): value is HistoryEntry[] {
  return Array.isArray(value) && value.every((e) => typeof e?.query === "string" && typeof e.timestamp === "number");
}

/**
 * A random tab id. `crypto.randomUUID` exists only in secure contexts (HTTPS or localhost); the Studio is also opened
 * over plain HTTP on a LAN address, where `getRandomValues` still works.
 */
function randomId(): string {
  if (typeof crypto.randomUUID === "function") return crypto.randomUUID();
  const bytes = crypto.getRandomValues(new Uint8Array(16));
  return Array.from(bytes, (b) => b.toString(16).padStart(2, "0")).join("");
}

function newTab(tabs: QueryTab[], language: LanguageId = "gql", name?: string): QueryTab {
  const used = new Set(tabs.map((t) => t.name));
  let n = tabs.length + 1;
  while (used.has(`Query ${n}`)) n++;
  return { id: randomId(), name: name ?? `Query ${n}`, language };
}

function loadTabs(): TabState {
  const stored = readJson<TabState | null>(TABS_KEY, null, (v): v is TabState | null => isTabState(v));
  if (stored) return stored;
  // The same id on every load until the tabs are first stored, so the text kept under it is found after a reload
  const tab: QueryTab = { id: "first", name: "Query 1", language: "gql" };
  return { tabs: [tab], activeTabId: tab.id };
}

/** A tab's text or parameters, from before 0.6.4 kept for the browser session only. */
function readTabStored(key: string): string | null {
  return readStored(key) ?? readStored(key, "session");
}

const FIRST_QUERY = "MATCH (n) RETURN n LIMIT 25";
/** The start query of each model's default language: a tab holding one (or nothing) follows the database's model. */
const START_QUERIES: Partial<Record<LanguageId, string>> = {
  gql: FIRST_QUERY,
  sparql: "SELECT ?s ?p ?o WHERE { ?s ?p ?o } LIMIT 25",
};
const NO_PARAMS: Params = {};

export function WorkbenchProvider({ children }: { children: ReactNode }) {
  const { activeDatabase, activeModel, health, refreshSchema, refreshDatabases } = useServer();
  const [tabState, setTabState] = useState<TabState>(loadTabs);
  const [texts, setTexts] = useState<Record<string, string>>(() => {
    const out: Record<string, string> = {};
    for (const tab of tabState.tabs) out[tab.id] = readTabStored(tabTextKey(tab.id)) ?? "";
    if (tabState.tabs.length === 1 && !out[tabState.activeTabId]) out[tabState.activeTabId] = FIRST_QUERY;
    return out;
  });
  const [running, setRunning] = useState(false);
  const [result, setResult] = useState<QueryResult | null>(null);
  const [raw, setRaw] = useState<QueryResponse | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [refused, setRefused] = useState<Refusal | undefined>();
  const [lastRun, setLastRun] = useState<WorkbenchContextValue["lastRun"]>(null);
  const [mainView, setMainView] = useState<MainView>("graph");
  const [resultsCollapsed, setResultsCollapsed] = useState(false);
  const [history, setHistory] = useState<HistoryEntry[]>(() => readJson(HISTORY_KEY, [], isHistory));
  const [saved, setSaved] = useState<SavedQuery[]>(() => readJson(SAVED_KEY, [], isSavedList));
  // Each tab's parameters as they last read, kept in the browser as its name and text are
  const [tabParams, setTabParams] = useState<Record<string, Params>>(() =>
    Object.fromEntries(tabState.tabs.map((tab) => [tab.id, readParams(readTabStored(tabParamsKey(tab.id)))])),
  );
  // Counts the loads of saved parameters, so the part mounts again with them
  const [paramsLoads, setParamsLoads] = useState(0);
  // The part (by its key) holding a row that does not read
  const [badParams, setBadParams] = useState<string | null>(null);
  const historyCursor = useRef(-1);
  // The text before Ctrl+Up stepped into the history, given back when stepping past the newest entry.
  const historyDraft = useRef("");
  // The run that may still answer; an older one finishing late is ignored.
  const runId = useRef(0);
  // The database a late answer is checked against: one for another database is never shown.
  const databaseRef = useRef(activeDatabase);
  useEffect(() => {
    databaseRef.current = activeDatabase;
  }, [activeDatabase]);

  const activeTab = tabState.tabs.find((t) => t.id === tabState.activeTabId) ?? tabState.tabs[0];
  const text = texts[activeTab.id] ?? "";
  const params = tabParams[activeTab.id] ?? NO_PARAMS;
  const paramsKey = `${activeTab.id}:${paramsLoads}`;
  // A new key mounts the part again with the parameters that last read (back on a tab, or a load), so no row is bad;
  // a tab's key comes back the same, so the note is cleared here, not left to the key no longer matching.
  const [mountedParams, setMountedParams] = useState(paramsKey);
  if (mountedParams !== paramsKey) {
    setMountedParams(paramsKey);
    setBadParams(null);
  }

  const persistTabs = useCallback((state: TabState) => writeJson(TABS_KEY, state), []);

  const writeText = useCallback(
    (value: string) => {
      setTexts((prev) => ({ ...prev, [activeTab.id]: value }));
      writeStored(tabTextKey(activeTab.id), value);
    },
    [activeTab.id],
  );
  // An edit by hand starts history stepping over from the newest entry.
  const setText = useCallback(
    (value: string) => {
      historyCursor.current = -1;
      writeText(value);
    },
    [writeText],
  );

  const writeParams = useCallback((id: string, value: Params) => {
    setTabParams((prev) => ({ ...prev, [id]: value }));
    writeStored(tabParamsKey(id), paramsJson(value));
  }, []);

  const setParams = useCallback(
    (next: Params | null) => {
      setBadParams(next === null ? paramsKey : null);
      if (next) writeParams(activeTab.id, next);
    },
    [paramsKey, activeTab.id, writeParams],
  );

  const updateTabs = useCallback(
    (update: (prev: TabState) => TabState) => {
      setTabState((prev) => {
        const next = update(prev);
        if (next !== prev) persistTabs(next);
        return next;
      });
    },
    [persistTabs],
  );

  const selectTab = useCallback(
    (id: string) => {
      historyCursor.current = -1;
      updateTabs((prev) => (prev.activeTabId === id ? prev : { ...prev, activeTabId: id }));
    },
    [updateTabs],
  );

  const addTabWith = useCallback(
    (query: string, language?: LanguageId, loaded?: Params, name?: string) => {
      const tab = newTab(tabState.tabs, language ?? activeTab.language, name);
      setTexts((prev) => ({ ...prev, [tab.id]: query }));
      writeStored(tabTextKey(tab.id), query);
      if (loaded) writeParams(tab.id, loaded);
      updateTabs((prev) => ({ tabs: [...prev.tabs, tab], activeTabId: tab.id }));
    },
    [updateTabs, tabState.tabs, activeTab.language, writeParams],
  );

  const addTab = useCallback(() => addTabWith(""), [addTabWith]);

  const closeTab = useCallback(
    (id: string) => {
      removeStored(tabTextKey(id));
      removeStored(tabParamsKey(id));
      setTexts((prev) => {
        const next = { ...prev };
        delete next[id];
        return next;
      });
      setTabParams((prev) => {
        const next = { ...prev };
        delete next[id];
        return next;
      });
      updateTabs((prev) => {
        const index = prev.tabs.findIndex((t) => t.id === id);
        if (index < 0) return prev;
        const tabs = prev.tabs.filter((t) => t.id !== id);
        // Closing the last tab leaves one empty tab, never none.
        if (tabs.length === 0) {
          const tab = newTab([]);
          return { tabs: [tab], activeTabId: tab.id };
        }
        const activeTabId = id === prev.activeTabId ? tabs[Math.min(index, tabs.length - 1)].id : prev.activeTabId;
        return { tabs, activeTabId };
      });
    },
    [updateTabs],
  );

  const renameTab = useCallback(
    (id: string, name: string) => {
      const trimmed = name.trim();
      if (!trimmed) return;
      updateTabs((prev) => ({ ...prev, tabs: prev.tabs.map((t) => (t.id === id ? { ...t, name: trimmed } : t)) }));
    },
    [updateTabs],
  );

  const rdf = isRdfModel(activeModel);
  const languages = useMemo(() => {
    const valid = rdf ? RDF_LANGUAGES : LPG_LANGUAGES;
    const offered = health?.features?.languages;
    return ALL_LANGUAGES.filter(
      (l) => valid.has(l) && (!offered || offered.includes(FEATURE_NAME[l] ?? l)),
    );
  }, [rdf, health]);
  const fallback: LanguageId = rdf ? "sparql" : "gql";
  const language = languages.includes(activeTab.language) ? activeTab.language : fallback;

  // An RDF database opens on SPARQL, a property graph on GQL: when the model changes, a tab still holding a start query
  // (or nothing) takes the model's language, and its start query. Adjusted while rendering, as the database below.
  const [shownRdf, setShownRdf] = useState(rdf);
  if (shownRdf !== rdf) {
    setShownRdf(rdf);
    const current = texts[activeTab.id] ?? "";
    const start = Object.values(START_QUERIES).includes(current);
    if ((start || !current.trim()) && languages.includes(fallback)) {
      if (start) setTexts((prev) => ({ ...prev, [activeTab.id]: START_QUERIES[fallback] ?? current }));
      setTabState((prev) => ({
        ...prev,
        tabs: prev.tabs.map((t) => (t.id === activeTab.id ? { ...t, language: fallback } : t)),
      }));
    }
  }

  const setLanguage = useCallback(
    (lang: LanguageId) =>
      updateTabs((prev) => ({
        ...prev,
        tabs: prev.tabs.map((t) => (t.id === prev.activeTabId ? { ...t, language: lang } : t)),
      })),
    [updateTabs],
  );

  const addHistory = useCallback((query: string, lang: LanguageId) => {
    setHistory((prev) => {
      if (prev[0]?.query === query && prev[0]?.language === lang) return prev;
      const next = [{ query, language: lang, timestamp: Date.now() }, ...prev].slice(0, MAX_HISTORY);
      writeJson(HISTORY_KEY, next);
      return next;
    });
    historyCursor.current = -1;
  }, []);

  const execute = useCallback(
    async (query: string, explain: boolean) => {
      const statement = query.trim();
      if (!statement) return;
      if (badParams === paramsKey) {
        // Nothing stale stays on screen, as after a failed run
        setResult(null);
        setRaw(null);
        setRefused(undefined);
        setError(PARAMS_NOTE);
        return;
      }
      const id = ++runId.current;
      const database = activeDatabase;
      const current = () => id === runId.current && databaseRef.current === database;
      setRunning(true);
      setError(null);
      setRefused(undefined);
      const body: QueryRequest = { query: explain ? `EXPLAIN ${statement}` : statement, language };
      if (activeDatabase !== "default") body.database = activeDatabase;
      if (Object.keys(params).length > 0) body.params = params;
      try {
        const response = await api.query(body);
        if (!current()) return;
        const next = toQueryResult(response);
        if (explain) next.plan = toPlan(response);
        setResult(next);
        setRaw(response);
        // A write changes the schema and the counts the sidebar shows.
        if (Object.values(response.counters ?? {}).some((n) => n > 0)) {
          refreshSchema();
          refreshDatabases();
        }
        if (explain) setMainView("plan");
        else if (mainView === "plan") setMainView("graph");
      } catch (err) {
        if (!current()) return;
        // A failed or refused run drops the old result, so nothing stale stays on screen.
        setResult(null);
        setRaw(null);
        const kind = refusedKind(err);
        if (kind) setRefused(kind);
        else setError(err instanceof GrafeoApiError ? err.detail : err instanceof Error ? err.message : String(err));
      } finally {
        if (current()) {
          setRunning(false);
          setLastRun({ database, language });
        }
      }
      if (!explain) addHistory(statement, language);
    },
    [language, activeDatabase, addHistory, mainView, refreshSchema, refreshDatabases, badParams, paramsKey, params],
  );

  const run = useCallback(() => void execute(text, false), [execute, text]);
  const explainFn = useCallback(() => void execute(text, true), [execute, text]);

  const historyStep = useCallback(
    (direction: 1 | -1) => {
      if (history.length === 0) return;
      const from = historyCursor.current;
      const next = Math.max(-1, Math.min(history.length - 1, from + direction));
      if (next === from) return;
      if (from === -1) historyDraft.current = text;
      historyCursor.current = next;
      writeText(next >= 0 ? history[next].query : historyDraft.current);
    },
    [history, text, writeText],
  );

  const saveQuery = useCallback(
    (name: string) => {
      const trimmed = name.trim();
      if (!trimmed || !text.trim()) return;
      setSaved((prev) => {
        const query: SavedQuery = { name: trimmed, query: text, language };
        if (Object.keys(params).length > 0) query.params = paramsJson(params);
        const next = [...prev, query];
        writeJson(SAVED_KEY, next);
        return next;
      });
    },
    [text, language, params],
  );

  const removeSaved = useCallback((index: number) => {
    setSaved((prev) => {
      const next = prev.filter((_, i) => i !== index);
      writeJson(SAVED_KEY, next);
      return next;
    });
  }, []);

  const openQuery = useCallback(
    (query: string, requested?: LanguageId, savedParams?: string, name?: string) => {
      // A language the active database does not run (or an unknown one from an older Studio) is not taken over:
      // the tab shows, and runs, the language it has.
      const lang = isLanguage(requested) && languages.includes(requested) ? requested : undefined;
      const loaded = savedParams === undefined ? undefined : readParams(savedParams);
      if (!text.trim()) {
        setText(query);
        if (lang) setLanguage(lang);
        if (name) renameTab(activeTab.id, name);
        if (loaded) {
          writeParams(activeTab.id, loaded);
          setParamsLoads((n) => n + 1);
        }
      } else {
        addTabWith(query, lang ?? language, loaded, name);
      }
    },
    [text, setText, setLanguage, renameTab, addTabWith, language, languages, writeParams, activeTab.id],
  );

  // A new database is a new graph: the old result and selection do not belong to it. Adjusted while rendering,
  // so no frame shows the old database's result.
  const [shownDatabase, setShownDatabase] = useState(activeDatabase);
  if (shownDatabase !== activeDatabase) {
    setShownDatabase(activeDatabase);
    setRunning(false);
    setResult(null);
    setRaw(null);
    setError(null);
    setRefused(undefined);
  }

  const value = useMemo<WorkbenchContextValue>(
    () => ({
      tabs: tabState.tabs,
      activeTab,
      text,
      setText,
      selectTab,
      addTab,
      closeTab,
      renameTab,
      language,
      languages,
      setLanguage,
      run,
      explain: EXPLAINABLE.has(language) ? explainFn : undefined,
      running,
      result,
      rawRows: raw?.rows ?? null,
      error,
      refused,
      lastRun,
      params,
      paramsKey,
      setParams,
      mainView,
      setMainView,
      resultsCollapsed,
      setResultsCollapsed,
      history,
      historyStep,
      saved,
      saveQuery,
      removeSaved,
      openQuery,
    }),
    [
      tabState.tabs, activeTab, text, setText, selectTab, addTab, closeTab, renameTab, language, languages, setLanguage, run,
      explainFn, running, result, raw, error, refused, lastRun, params, paramsKey, setParams, mainView, resultsCollapsed, history,
      historyStep, saved, saveQuery, removeSaved, openQuery,
    ],
  );
  return <WorkbenchContext.Provider value={value}>{children}</WorkbenchContext.Provider>;
}

export function useWorkbench(): WorkbenchContextValue {
  const ctx = useContext(WorkbenchContext);
  if (!ctx) throw new Error("useWorkbench must be used within WorkbenchProvider");
  return ctx;
}
