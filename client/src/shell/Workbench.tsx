import { useState, type ReactNode } from "react";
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
import type { Explorer } from "./explorer";

/** The editor, with Ctrl+Up and Ctrl+Down stepping through the history, and the query's parameters under it. */
export function EditorArea() {
  const wb = useWorkbench();
  const { activeDatabase } = useServer();
  const [saving, setSaving] = useState(false);

  return (
    <div className="st-editor">
      <QueryEditor
        value={wb.text}
        onChange={wb.setText}
        language={wb.language}
        languages={wb.languages}
        onLanguageChange={wb.setLanguage}
        onRun={wb.run}
        onExplain={wb.explain}
        onSave={() => setSaving(true)}
        onHistoryStep={wb.historyStep}
        running={wb.running}
        database={activeDatabase}
      />
      <QueryParameters key={wb.paramsKey} defaultValue={wb.params} onChange={wb.setParams} />
      <SaveQueryDialog
        open={saving}
        onClose={() => setSaving(false)}
        onSave={(name) => {
          wb.saveQuery(name);
          setSaving(false);
        }}
      />
    </div>
  );
}

function SaveQueryDialog({ open, onClose, onSave }: { open: boolean; onClose(): void; onSave(name: string): void }) {
  const [name, setName] = useState("");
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
        <TextInput value={name} onChange={setName} placeholder="friends of Richard" maxLength={80} autoComplete="off" />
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
  if (wb.running) return <StateNote kind="running" />;
  if (wb.refused) return <StateNote kind={wb.refused} />;
  if (wb.error) return <StateNote kind="error" message={wb.error} />;
  if (!wb.result) return <StateNote kind="empty" />;
  return (
    <ResultsPanel
      result={wb.result}
      collapsed={wb.resultsCollapsed}
      onCollapsedChange={wb.setResultsCollapsed}
      // The main area shows the table itself; the panel then keeps only its warnings line
      hidden={wb.mainView === "table"}
      json={serverJson(wb.result, wb.rawRows)}
      onSelect={ws.select}
      view={
        ws.selection.nodes.length >= 2 && resultsFor !== ws.selection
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
