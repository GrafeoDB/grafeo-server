import { Outlet, useLocation, useNavigate } from "react-router-dom";
import {
  AppShell,
  Button,
  QueryTabs,
  ShortcutHelp,
  StatusBar,
  StatusItem,
  TopBar,
  FORBIDDEN_NOTE,
  UNAUTHENTICATED_NOTE,
  selectedText,
  type Shortcut,
} from "@grafeo-db/ui";
import { useServer } from "../context/ServerContext";
import { useWorkbench } from "../context/WorkbenchContext";
import { CHARACTER_KEYS, useExplorer, type Explorer } from "./explorer";
import SignIn from "./SignIn";
import StudioSidebar from "./StudioSidebar";
import { EditorArea, InspectorArea, MainArea, ResultsArea } from "./Workbench";
import { languageName, modelName, resultLine } from "./format";

const SHORTCUTS: Shortcut[] = [
  { keys: ["Ctrl", "Enter"], action: "Run the query" },
  { keys: ["Ctrl", "↑"], action: "Previous query from the history" },
  { keys: ["Ctrl", "↓"], action: "Next query from the history" },
  { keys: ["←", "→"], action: "Move between query tabs" },
  { keys: ["Delete"], action: "Close the focused query tab" },
  { keys: ["?"], action: "Show keyboard shortcuts" },
];

/** The refusal in a few words, for the status bar. */
const REFUSED_SHORT = {
  unauthenticated: UNAUTHENTICATED_NOTE.split(".")[0],
  forbidden: FORBIDDEN_NOTE.split(".")[0],
};

function StudioStatus({ explorer }: { explorer: Explorer }) {
  const { reachable, activeModel } = useServer();
  const { ws } = explorer;
  const wb = useWorkbench();
  let state;
  if (reachable === false) state = <StatusItem tone="error">Server unreachable</StatusItem>;
  else if (wb.running) state = <StatusItem>Running query…</StatusItem>;
  else if (wb.refused) state = <StatusItem tone="error">{REFUSED_SHORT[wb.refused]}</StatusItem>;
  // The graph area shows the error itself
  else if (wb.error) state = <StatusItem tone="error">Query failed</StatusItem>;
  else state = <StatusItem tone="ok">Ready</StatusItem>;
  return (
    <StatusBar
      start={
        <>
          {state}
          <StatusItem>{languageName(wb.language)}</StatusItem>
          <StatusItem>{modelName(activeModel)}</StatusItem>
        </>
      }
      end={
        <>
          {ws.selection.nodes.length >= 2 ? <StatusItem>{selectedText(ws.selection.nodes.length)}</StatusItem> : null}
          {/* What the graph shows, after expand, remove and keep only */}
          {ws.result && !wb.running ? <StatusItem>{resultLine(ws.result)}</StatusItem> : null}
          <StatusItem>{window.location.host}</StatusItem>
        </>
      }
    />
  );
}

/**
 * The Studio's frame: the top bar, sidebar and status bar stay, and the work area is the workbench at `/` or a page
 * on every other route, with the workbench kept behind it.
 */
export default function StudioShell() {
  const { pathname } = useLocation();
  const navigate = useNavigate();
  const { health, tokenSignIn, signOut } = useServer();
  const wb = useWorkbench();
  const explorer = useExplorer();
  const onWorkbench = pathname === "/";

  // A server that takes tokens asks for one before the Studio shows anything it would load with it. Until /health
  // says whether it does, nothing shows: a page would ask the API, and a token server would refuse it.
  if (tokenSignIn.waiting) return null;
  if (tokenSignIn.needed) {
    return (
      <AppShell
        variant="workbench"
        top={<TopBar appName="Grafeo Studio" version={health?.version} />}
        page={<SignIn />}
        status={<StatusBar start={<StatusItem>Not signed in</StatusItem>} end={<StatusItem>{window.location.host}</StatusItem>} />}
      />
    );
  }

  const top = (
    <TopBar
      appName="Grafeo Studio"
      version={health?.version}
      tabs={
        <QueryTabs
          tabs={wb.tabs}
          activeId={onWorkbench ? wb.activeTab.id : null}
          onSelect={(id) => {
            wb.selectTab(id);
            if (!onWorkbench) navigate("/");
          }}
          onClose={wb.closeTab}
          onRename={wb.renameTab}
          onAdd={() => {
            wb.addTab();
            if (!onWorkbench) navigate("/");
          }}
        />
      }
      help={<ShortcutHelp shortcuts={[...SHORTCUTS, ...explorer.keys.shortcuts]} characterKeys={CHARACTER_KEYS} />}
      actions={
        tokenSignIn.signedIn ? (
          <Button size="sm" variant="ghost" onClick={signOut}>
            Sign out
          </Button>
        ) : undefined
      }
    />
  );

  // The workbench areas are always given: while a page shows they stay mounted and hidden, so the graph keeps its
  // layout, zoom and selection, and the editor its text and undo history.
  return (
    <AppShell
      variant="workbench"
      top={top}
      sidebar={<StudioSidebar />}
      page={onWorkbench ? undefined : <Outlet />}
      editor={<EditorArea />}
      main={<MainArea explorer={explorer} />}
      inspector={<InspectorArea explorer={explorer} />}
      inspectorOpen={explorer.inspector.open && wb.result !== null && !wb.running}
      onInspectorClose={explorer.inspector.close}
      results={<ResultsArea explorer={explorer} />}
      status={<StudioStatus explorer={explorer} />}
    />
  );
}
