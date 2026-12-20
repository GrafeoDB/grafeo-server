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
  ResultsPanel,
  ResultsTable,
  Select,
  StateNote,
  TextInput,
  ViewSwitch,
  locationOf,
  type Dimension,
  type LayoutName,
  type QueryResult,
} from "@grafeo-db/ui";
import { useServer } from "../context/ServerContext";
import { useWorkbench } from "../context/WorkbenchContext";

/** The editor, with Ctrl+Up and Ctrl+Down stepping through the history. */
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

/** The graph in 2D, 2.5D or 3D, or another view of the result, with the floating view switch. */
export function MainArea() {
  const wb = useWorkbench();
  const { result, running, mainView } = wb;
  const [dimension, setDimension] = useState<Dimension>("2d");
  const [layout, setLayout] = useState<LayoutName>("classic");
  let body: ReactNode;
  if (mainView === "graph" || !result || running) {
    const tools = (
      <Select
        size="sm"
        aria-label="Layout"
        options={LAYOUTS}
        value={layout}
        onChange={(next) => setLayout(next as LayoutName)}
      />
    );
    // Nodes with a point property are drawn where they are: on a map in 2D, on the globe in 3D
    body = (
      <GraphStage
        result={result}
        dimension={dimension}
        onDimensionChange={setDimension}
        layout={layout}
        positionOf={locationOf}
        view={{
          running,
          error: wb.error,
          refused: wb.refused,
          selectedId: wb.selectedId,
          onSelect: wb.setSelectedId,
          tools,
        }}
        view3d={{ running, error: wb.error, selectedId: wb.selectedId, onSelect: wb.setSelectedId, tools }}
      />
    );
  } else if (mainView === "table") {
    // The results panel is hidden while the main area shows the table, so the copies come here
    body = (
      <>
        <div className="st-main-copy">
          <CopyResults result={result} json={serverJson(result, wb.rawRows)} />
        </div>
        <ResultsTable result={result} onSelect={wb.setSelectedId} />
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

export function InspectorArea() {
  const wb = useWorkbench();
  return (
    <Inspector
      result={wb.running ? null : wb.result}
      selectedId={wb.selectedId}
      onSelect={wb.setSelectedId}
      refused={wb.refused}
    />
  );
}

export function ResultsArea() {
  const wb = useWorkbench();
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
      onSelect={wb.setSelectedId}
    />
  );
}
