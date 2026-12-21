import { useId, useLayoutEffect, useRef, useState, type ReactNode } from "react";
import {
  Button,
  CopyResults,
  Dialog,
  Field,
  GraphStage,
  Inspector,
  JsonView,
  PlanView,
  QueryEditor,
  QueryParameters,
  ResultsPanel,
  ResultsTable,
  RUN_LABEL,
  RUNNING_LABEL,
  Select,
  SelectionBar,
  SelectionTable,
  StateNote,
  TextInput,
  ViewSwitch,
  locationOf,
  type LayoutName,
  type QueryResult,
  type Selection,
} from "@grafeo-db/ui";
import { useServer } from "../context/ServerContext";
import { useWorkbench } from "../context/WorkbenchContext";
import { useStudioPhone, type Explorer } from "./explorer";

/** "2 parameters", or nothing without any. */
function parametersText(n: number): string {
  return n === 0 ? "" : `${n} ${n === 1 ? "parameter" : "parameters"}`;
}

/**
 * The editor, with Ctrl+Up and Ctrl+Down stepping through the history, and the query's parameters under it. On a phone
 * a run folds both to one line, the query's start and Run, so the graph gets the screen; the line opens them again.
 */
export function EditorArea() {
  const wb = useWorkbench();
  const { activeDatabase } = useServer();
  const [saving, setSaving] = useState(false);
  const phone = useStudioPhone();
  // The tab whose run folded the editor. A failed run (or a parameter that does not read) opens it again, to fix
  const [foldedTab, setFoldedTab] = useState<string | null>(null);
  const folded = phone && foldedTab === wb.activeTab.id && !wb.error && wb.text.trim() !== "";
  const area = useRef<HTMLDivElement>(null);
  const bodyId = useId();
  const wasFolded = useRef(false);
  useLayoutEffect(() => {
    if (folded === wasFolded.current) return;
    wasFolded.current = folded;
    // Focus in the part that folded away, or lost with it, follows: to the line's Run, or into the opened editor
    const at = document.activeElement;
    if (at === document.body || (at && area.current?.contains(at))) {
      area.current?.querySelector<HTMLElement>(folded ? ".st-fold-run" : ".cm-content")?.focus();
    }
  }, [folded]);
  const run = () => {
    wb.run();
    if (phone) setFoldedTab(wb.activeTab.id);
  };
  const query = wb.text.trim().replace(/\s+/g, " ");
  const summary = [query.length > 80 ? `${query.slice(0, 80)}…` : query, parametersText(Object.keys(wb.params).length)];

  return (
    <div ref={area} className="st-editor">
      {folded ? (
        <div className="st-fold">
          <button
            type="button"
            className="st-fold-open"
            aria-expanded="false"
            aria-controls={bodyId}
            aria-label={`Edit query: ${summary.filter(Boolean).join(", ")}`}
            onClick={() => setFoldedTab(null)}
          >
            <span className="st-fold-query">{summary[0]}</span>
            {summary[1] ? <span className="st-fold-count">{summary[1]}</span> : null}
            <svg width="12" height="12" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true" focusable="false">
              <path d="M4 6l4 4 4-4" />
            </svg>
          </button>
          {/* aria-disabled, not disabled, while running, as the editor's Run: a disabled button drops focus */}
          <Button
            variant="primary"
            className="st-fold-run"
            aria-disabled={wb.running || undefined}
            onClick={() => {
              if (!wb.running) run();
            }}
          >
            {wb.running ? RUNNING_LABEL : RUN_LABEL}
          </Button>
        </div>
      ) : null}
      {/* Folded, the editor stays mounted: its text, undo history and parameter rows wait under the line */}
      <div id={bodyId} className="st-editor-body" hidden={folded}>
        <QueryEditor
          value={wb.text}
          onChange={wb.setText}
          language={wb.language}
          languages={wb.languages}
          onLanguageChange={wb.setLanguage}
          onRun={run}
          onExplain={wb.explain}
          onSave={() => setSaving(true)}
          onHistoryStep={wb.historyStep}
          running={wb.running}
          database={activeDatabase}
        />
        <QueryParameters key={wb.paramsKey} defaultValue={wb.params} onChange={wb.setParams} />
      </div>
      <SaveQueryDialog
        open={saving}
        defaultName={wb.activeTab.name}
        onClose={() => setSaving(false)}
        onSave={(name) => {
          wb.saveQuery(name);
          setSaving(false);
        }}
      />
    </div>
  );
}

function SaveQueryDialog({
  open,
  defaultName,
  onClose,
  onSave,
}: {
  open: boolean;
  /** The tab's name, which the field opens with. */
  defaultName: string;
  onClose(): void;
  onSave(name: string): void;
}) {
  const [name, setName] = useState("");
  const [shownOpen, setShownOpen] = useState(open);
  if (shownOpen !== open) {
    setShownOpen(open);
    if (open) setName(defaultName);
  }
  const close = () => {
    setName("");
    onClose();
  };
  const save = () => {
    if (!name.trim()) return;
    onSave(name);
    setName("");
  };
  return (
    <Dialog
      open={open}
      onClose={close}
      title="Save query"
      onSubmit={save}
      footer={
        <>
          <Button onClick={close}>Cancel</Button>
          <Button type="submit" variant="primary" disabled={!name.trim()}>
            Save query
          </Button>
        </>
      }
    >
      <Field label="Name" hint="Kept in this browser, under Saved queries.">
        <TextInput
          value={name}
          onChange={setName}
          // Selected, so typing replaces the tab's name
          onFocus={(e) => e.currentTarget.select()}
          placeholder="friends of Richard"
          maxLength={80}
          autoComplete="off"
        />
      </Field>
    </Dialog>
  );
}

/** The JSON the views show and Copy JSON copies: the rows as the server sent them, not the graph shape. */
function serverJson(result: QueryResult, rawRows: unknown[][] | null) {
  return { columns: result.columns, rows: rawRows ?? result.rows };
}

/** The layouts the graph offers, Classic (the default) first: the short list the IDE offers too. */
const LAYOUTS: { value: LayoutName; label: string }[] = [
  { value: "classic", label: "Classic" },
  { value: "kosmeo", label: "Kosmeo" },
  { value: "tree", label: "Tree" },
  { value: "radial", label: "Radial" },
  { value: "layered", label: "Layered" },
  { value: "circle", label: "Circle" },
];

/**
 * The graph in 2D, 2.5D or 3D, or another view of the result, with the floating view switch. The graph shows the
 * working set: the result as expand, remove and keep only left it, with the selection bar beside the layout.
 */
export function MainArea({ explorer }: { explorer: Explorer }) {
  const wb = useWorkbench();
  const { result, running, mainView } = wb;
  const { ws, keys, stage, dimension, setDimension, querySelection, inspector } = explorer;
  const [layout, setLayout] = useState<LayoutName>("classic");
  let body: ReactNode;
  if (mainView === "graph" || !result || running) {
    const tools = (
      <>
        <Select
          size="sm"
          aria-label="Layout"
          options={LAYOUTS}
          value={layout}
          onChange={(next) => setLayout(next as LayoutName)}
        />
        <SelectionBar workingSet={ws} onQuerySelection={querySelection} />
        {inspector.onAsk ? (
          <Button size="sm" variant="ghost" aria-expanded={inspector.open} onClick={inspector.toggle}>
            Inspect
          </Button>
        ) : null}
      </>
    );
    // Nodes with a point property are drawn where they are: on a map in 2D, on the globe in 3D. The stage element is
    // where the stage's keys work, and takes focus after an undo in 3D.
    body = (
      <div ref={stage} className="st-stage" tabIndex={-1}>
        <GraphStage
          result={ws.result}
          dimension={dimension}
          onDimensionChange={setDimension}
          layout={layout}
          positionOf={locationOf}
          view={{ ...ws.view, ...keys.view, running, error: wb.error, refused: wb.refused, tools }}
          view3d={{ ...ws.view3d, ...keys.view3d, running, error: wb.error, tools }}
        />
      </div>
    );
  } else if (mainView === "table") {
    // The results panel is hidden while the main area shows the table, so the copies come here
    body = (
      <>
        <div className="st-main-copy">
          <CopyResults result={result} json={serverJson(result, wb.rawRows)} />
        </div>
        <ResultsTable result={result} onSelect={ws.select} />
      </>
    );
  } else if (mainView === "json") {
    body = <JsonView value={serverJson(result, wb.rawRows)} total={result.rows.length} />;
  } else {
    body = <PlanView plan={result.plan} />;
  }
  const shown = mainView === "graph" || !result || running ? "graph" : mainView;
  return (
    <div className={`st-main st-main-${shown}`}>
      {body}
      <ViewSwitch value={mainView} onChange={wb.setMainView} />
    </div>
  );
}

/** One item, or with a multi-selection its summary; a node's details offer the working set's actions. */
export function InspectorArea({ explorer }: { explorer: Explorer }) {
  const wb = useWorkbench();
  const { inspector } = explorer.ws;
  return <Inspector {...inspector} result={wb.running ? null : inspector.result} refused={wb.refused} />;
}

/** The result's rows, or with two or more nodes selected the selection table, until Show results. */
export function ResultsArea({ explorer }: { explorer: Explorer }) {
  const wb = useWorkbench();
  const { ws, querySelection } = explorer;
  // The selection whose table gave way to the results: a new selection lists again
  const [resultsFor, setResultsFor] = useState<Selection | null>(null);
  const listing = ws.selection.nodes.length >= 2 && resultsFor !== ws.selection;
  // On a phone the selection table starts folded to its head, so the graph keeps the screen; it stays open, once
  // opened, until the selection table goes
  const foldsSelection = useStudioPhone() && listing;
  const [selectionOpen, setSelectionOpen] = useState(false);
  if (selectionOpen && !listing) setSelectionOpen(false);
  if (wb.running) return <StateNote kind="running" />;
  if (wb.refused) return <StateNote kind={wb.refused} />;
  // The graph area shows the error, which a failed query leaves in every view
  if (wb.error) return <StateNote kind="note" message="No results: the query failed." />;
  if (!wb.result) return <StateNote kind="empty" />;
  return (
    <ResultsPanel
      result={wb.result}
      collapsed={foldsSelection ? !selectionOpen : wb.resultsCollapsed}
      onCollapsedChange={foldsSelection ? (collapsed) => setSelectionOpen(!collapsed) : wb.setResultsCollapsed}
      // The main area shows the table itself; the panel then keeps only its warnings line
      hidden={wb.mainView === "table"}
      json={serverJson(wb.result, wb.rawRows)}
      onSelect={ws.select}
      view={
        listing
          ? {
              title: "Selection",
              actions: (
                <Button size="sm" variant="ghost" onClick={() => setResultsFor(ws.selection)}>
                  Show results
                </Button>
              ),
              content: <SelectionTable workingSet={ws} onQuerySelection={querySelection} />,
            }
          : undefined
      }
    />
  );
}
