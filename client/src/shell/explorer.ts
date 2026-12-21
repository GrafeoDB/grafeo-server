import { useRef, useState } from "react";
import { useNarrow, usePhone, useStageShortcuts, useWorkingSet, type Dimension, type Selection } from "@grafeo-db/ui";
import { api } from "../api/client";
import { toQueryResult } from "../adapter/toQueryResult";
import { useServer } from "../context/ServerContext";
import { useWorkbench } from "../context/WorkbenchContext";
import type { QueryRequest } from "../types/api";

/** Where the shortcut help keeps its switch for the single-key shortcuts. */
export const CHARACTER_KEYS = "grafeo-studio-character-keys";

/** One hop from the nodes: each node's relationships and the nodes at their other end. */
// shortcut: no LIMIT, so a node with a very large neighbourhood draws it all; add one with a "more" step if that bites
export const EXPAND_QUERY = "MATCH (n)-[r]-(m) WHERE id(n) IN $ids RETURN n, r, m";

/**
 * The selection as a GQL statement: its nodes, and the selected relationships between them. A relationship's id
 * loses the `e` the adapter puts before it.
 */
export function selectionQuery({ nodes, edges }: Selection): string {
  const list = (ids: readonly string[]) => `[${ids.join(", ")}]`;
  const match = `MATCH (n) WHERE id(n) IN ${list(nodes)}`;
  if (edges.length === 0) return `${match}\nRETURN n`;
  return `${match}\nOPTIONAL MATCH (n)-[r]->(m) WHERE id(r) IN ${list(edges.map((id) => id.slice(1)))}\nRETURN n, r, m`;
}

/** A phone: the shell's phone size at a narrow width, where the inspector is a drawer over the graph. */
export function useStudioPhone(): boolean {
  // Both hooks run on every render, so their order never changes
  const phone = usePhone();
  const narrow = useNarrow();
  return phone && narrow;
}

/**
 * The graph's working set and the stage's keys, held above the workbench areas so the graph, the selection table, the
 * inspector, the status bar and the shortcut help read one selection.
 */
export function useExplorer() {
  const wb = useWorkbench();
  const { activeDatabase } = useServer();
  const stage = useRef<HTMLDivElement>(null);
  const [dimension, setDimension] = useState<Dimension>("2d");
  const ws = useWorkingSet(wb.result, {
    stage,
    // Against the active database, which is the result's: a new database clears the result
    onExpand: async (ids) => {
      const body: QueryRequest = { query: EXPAND_QUERY, language: "gql", params: { ids: ids.map((id) => BigInt(id)) } };
      if (activeDatabase !== "default") body.database = activeDatabase;
      return toQueryResult(await api.query(body));
    },
  });
  // The stage is mounted only while the graph shows, so the keys need no `enabled`
  const keys = useStageShortcuts({ stage, dimension, workingSet: ws, characterKeys: CHARACTER_KEYS });
  /** The selection as GQL in the editor, as an example opens (a new tab when the active one holds text); runs nothing. */
  const querySelection = (selection: Selection) => wb.openQuery(selectionQuery(selection), "gql");
  // On a phone the inspector drawer would cover most of the graph: a selection there leaves it shut until Inspect, in
  // the graph's tools, opens it. The other views keep opening it on a selection, as they have no Inspect.
  const drawerOnAsk = useStudioPhone() && wb.mainView === "graph";
  const [inspecting, setInspecting] = useState(false);
  if (inspecting && !ws.hasSelection) setInspecting(false);
  const inspector = {
    /** Shows Inspect, which opens and closes the drawer. */
    onAsk: drawerOnAsk && ws.hasSelection,
    open: ws.hasSelection && (!drawerOnAsk || inspecting),
    toggle: () => setInspecting((was) => !was),
    // On a phone closing the drawer keeps the selection, as it opened without clearing anything
    close: drawerOnAsk ? () => setInspecting(false) : ws.clear,
  };
  return { ws, keys, stage, dimension, setDimension, querySelection, inspector };
}

export type Explorer = ReturnType<typeof useExplorer>;
