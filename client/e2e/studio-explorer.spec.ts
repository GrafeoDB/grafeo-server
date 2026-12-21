import { test, expect, type Locator, type Page } from "@playwright/test";
import { startServer, type RunningServer } from "./server";

/**
 * The Explorer and the query parameters: a lasso selection listed alike in the bar, the table, the inspector and the
 * status bar; expand through the server and undo; the stage's keys and the switch that turns them off; parameters typed
 * by keyboard, a point sent and read back, and a saved query that keeps its parameters.
 */

let server: RunningServer | undefined;

test.afterEach(async () => {
  await server?.stop();
  server = undefined;
});

/** Three people and their company. */
const SEED =
  "INSERT (:Person {name: 'Richard Hendricks', age: 31})-[:KNOWS]->(:Person {name: 'Jared Dunn', age: 35})" +
  "-[:WORKS_AT]->(:Company {name: 'Pied Piper'})<-[:WORKS_AT]-(:Person {name: 'Dinesh Chugtai', age: 30})";

async function open(page: Page, path = "/studio/") {
  server ??= await startServer({ kind: "none" });
  await page.goto(server.base + path);
  await expect(page.getByText("Connected", { exact: true })).toBeVisible();
}

function editor(page: Page) {
  return page.getByRole("textbox", { name: "Query editor" });
}

function runButton(page: Page) {
  return page.getByRole("button", { name: "Run", exact: true });
}

/** The next query sent to the server. */
function querySent(page: Page) {
  return page.waitForRequest((req) => req.method() === "POST" && new URL(req.url()).pathname === "/query");
}

/** The line a run folds the editor to on a phone, which opens it again. */
function foldLine(page: Page) {
  return page.getByRole("button", { name: /^Edit query: / });
}

/** Types `query` into the editor in place of its text, opening it first when a run on a phone folded it. */
async function write(page: Page, query: string) {
  if (await foldLine(page).isVisible()) await foldLine(page).click();
  const box = editor(page);
  await box.click();
  await page.keyboard.press("ControlOrMeta+a");
  await page.keyboard.press("Delete");
  await box.pressSequentially(query);
}

/** Runs what the editor holds and waits for the answer. */
async function runIt(page: Page) {
  const answered = page.waitForResponse((res) => res.request().method() === "POST" && new URL(res.url()).pathname === "/query");
  await runButton(page).click();
  await answered;
  await expect(runButton(page)).toBeVisible();
}

async function run(page: Page, query: string) {
  await write(page, query);
  await runIt(page);
}

/** The status bar's line for what the graph shows, such as "3 nodes · 0 edges · 1 ms". */
function graphLine(page: Page) {
  return page.locator(".gu-statusbar").getByText(/\d+ nodes? · \d+ edges?/);
}

/** A lasso drawn just inside the stage, starting at its left edge's middle, clear of the floating controls. */
async function lasso(page: Page) {
  const r = (await page.locator(".st-stage").boundingBox())!;
  const inset = 16;
  const path = [
    [r.x + inset, r.y + r.height / 2],
    [r.x + inset, r.y + inset],
    [r.x + r.width - inset, r.y + inset],
    [r.x + r.width - inset, r.y + r.height - inset],
    [r.x + inset, r.y + r.height - inset],
    [r.x + inset, r.y + r.height / 2 + 1],
  ];
  await page.mouse.move(path[0][0], path[0][1]);
  await page.mouse.down();
  for (const [x, y] of path.slice(1)) await page.mouse.move(x, y, { steps: 8 });
  await page.mouse.up();
}

/** The selection strip in the graph's tools: "3 selected", Expand, Query, Clear and Undo. */
function strip(page: Page) {
  return page.getByRole("group", { name: "Selection", exact: true });
}

/** Skips a browser that draws no graph (no WebGL), where nothing can be lassoed. */
async function needsCanvas(page: Page) {
  await expect(page.locator(".gu-shell-main .gu-graph")).toBeVisible();
  test.skip((await page.locator(".gu-shell-main .gu-graph canvas").count()) === 0, "this browser draws no graph (no WebGL)");
}

test("S and a lasso select nodes, listed alike in the bar, the table, the inspector and the status bar", async ({ page }) => {
  await open(page);
  await run(page, SEED);
  await run(page, "MATCH (p:Person) RETURN p");
  await expect(graphLine(page)).toContainText("3 nodes · 0 edges");
  await needsCanvas(page);

  // The stage's key works page-wide, here with focus on Run
  await page.keyboard.press("s");
  await expect(page.getByRole("button", { name: "Lasso select" })).toHaveAttribute("aria-pressed", "true");
  await lasso(page);
  await expect(strip(page)).toContainText("3 selected");
  await expect(page.locator(".gu-statusbar").getByText("3 selected", { exact: true })).toBeVisible();
  await expect(page.getByRole("complementary", { name: "Inspector" }).getByRole("heading", { name: "3 selected" })).toBeVisible();

  // The table in the results area: a row per node, sortable, filtered, downloadable
  const table = page.getByRole("table", { name: "Selected nodes" });
  await expect(table.getByRole("row")).toHaveCount(4);
  const age = table.getByRole("columnheader", { name: "age" });
  await age.getByRole("button").click();
  await expect(age).toHaveAttribute("aria-sort", "ascending");
  await expect(table.getByRole("row").nth(1)).toContainText("Dinesh Chugtai");
  await page.getByRole("searchbox", { name: "Filter rows" }).fill("jared");
  await expect(table.getByRole("row")).toHaveCount(2);
  const downloaded = page.waitForEvent("download");
  await page.getByRole("button", { name: "Download CSV" }).click();
  const download = await downloaded;
  expect(download.suggestedFilename()).toBe("selection-nodes.csv");
  const csv = await (await download.createReadStream()).toArray();
  expect(Buffer.concat(csv).toString()).toMatch(/^Name,Labels,age,name\r?\nJared Dunn,Person,35,Jared Dunn/);
  await page.getByRole("searchbox", { name: "Filter rows" }).fill("");

  // Expand asks the server for one hop from the selection
  const sent = querySent(page);
  await page.getByRole("button", { name: "Expand 3" }).click();
  expect((await sent).postData()).toContain("WHERE id(n) IN $ids");
  await expect(graphLine(page)).toContainText("4 nodes · 3 edges");

  // Remove sends focus to Undo, which puts the nodes back
  await page.getByRole("button", { name: "Remove 3" }).click();
  await expect(graphLine(page)).toContainText("1 node · 0 edges");
  await expect(strip(page).getByRole("button", { name: "Undo remove" })).toBeFocused();
  await page.keyboard.press("Enter");
  await expect(graphLine(page)).toContainText("4 nodes · 3 edges");
});

test("Show results gives the results back the table took over, and Escape clears the selection", async ({ page }) => {
  await open(page);
  await run(page, SEED);
  await run(page, "MATCH (p:Person) RETURN p");
  await needsCanvas(page);
  // B turns box select on, S moves to lasso select
  await page.keyboard.press("b");
  await expect(page.getByRole("button", { name: "Box select" })).toHaveAttribute("aria-pressed", "true");
  await page.keyboard.press("s");
  await expect(page.getByRole("button", { name: "Box select" })).toHaveAttribute("aria-pressed", "false");
  await expect(page.getByRole("button", { name: "Lasso select" })).toHaveAttribute("aria-pressed", "true");
  await lasso(page);
  await expect(strip(page)).toContainText("3 selected");
  await expect(page.getByRole("table", { name: "Selected nodes" })).toBeVisible();

  await page.getByRole("button", { name: "Show results" }).click();
  await expect(page.getByRole("table", { name: "Results" })).toBeVisible();
  await expect(page.getByRole("table", { name: "Selected nodes" })).toHaveCount(0);

  await page.keyboard.press("Escape");
  await expect(strip(page)).toHaveCount(0);
  await expect(page.locator(".gu-statusbar").getByText(/selected/)).toHaveCount(0);
});

test("a node's Expand neighbours in the inspector adds its hop from the server, and undo takes it back", async ({ page }) => {
  await open(page);
  await run(page, SEED);
  await run(page, "MATCH (n:Person {name: 'Jared Dunn'}) RETURN n");
  await expect(graphLine(page)).toContainText("1 node · 0 edges");
  await page.getByRole("table", { name: "Results" }).getByRole("button", { name: /Jared Dunn/ }).first().click();
  const inspector = page.getByRole("complementary", { name: "Inspector" });
  await inspector.getByRole("button", { name: "Expand neighbours" }).click();
  await expect(graphLine(page)).toContainText("3 nodes · 2 edges");
  // The table's rows stay the query's
  await expect(page.getByRole("table", { name: "Results" }).getByRole("row")).toHaveCount(2);
  await expect(strip(page).getByRole("button", { name: "Undo expand" })).toBeVisible();
  await strip(page).getByRole("button", { name: "Undo expand" }).click();
  await expect(graphLine(page)).toContainText("1 node · 0 edges");
});

test("the stage's keys are listed in the help, leave the editor's typing alone, and turn off with its switch", async ({ page }) => {
  await open(page);
  await run(page, SEED);
  await run(page, "MATCH (n) RETURN n");
  const lassoSelect = page.getByRole("button", { name: "Lasso select" });
  await expect(lassoSelect).toHaveAttribute("aria-pressed", "false");

  // Typed in the editor, s is a letter
  await editor(page).click();
  await page.keyboard.press("End");
  await page.keyboard.type(" s");
  await expect(editor(page)).toContainText("RETURN n s");
  await expect(lassoSelect).toHaveAttribute("aria-pressed", "false");

  await runButton(page).focus();
  await page.keyboard.press("?");
  const help = page.getByRole("dialog", { name: "Keyboard shortcuts" });
  await expect(help.getByText("Lasso select on or off (2D)")).toBeVisible();
  await expect(help.getByText("Clear the selection")).toBeVisible();
  const keys = help.getByRole("checkbox", { name: "Single-key shortcuts" });
  await expect(keys).toBeChecked();
  await keys.click();
  await expect(keys).not.toBeChecked();
  await page.keyboard.press("Escape");
  await expect(help).toHaveCount(0);

  // Off: S does nothing, after a reload too
  await runButton(page).focus();
  await page.keyboard.press("s");
  await expect(lassoSelect).toHaveAttribute("aria-pressed", "false");
  await page.reload();
  await expect(page.getByText("Connected", { exact: true })).toBeVisible();
  await page.getByRole("button", { name: "Keyboard shortcuts" }).click();
  const again = page.getByRole("dialog", { name: "Keyboard shortcuts" });
  await expect(again.getByRole("checkbox", { name: "Single-key shortcuts" })).not.toBeChecked();
});

/** Picks `option` in the focused select by keys alone. */
async function chooseByKeys(page: Page, select: Locator, option: string) {
  await expect(select).toBeFocused();
  await page.keyboard.press("ArrowDown");
  const highlighted = page.locator('[role="option"][data-highlighted]');
  await expect(highlighted).toHaveCount(1);
  for (let step = 0; step < 10 && (await highlighted.textContent()) !== option; step++) await page.keyboard.press("ArrowDown");
  await expect(highlighted).toHaveText(option);
  await page.keyboard.press("Enter");
  await expect(select).toHaveText(option);
}

test("parameters typed by keyboard go to the server, a point comes back as a place and a big integer exact", async ({ page }) => {
  await open(page);
  await write(page, "RETURN $where AS here, $n AS n");
  await page.getByRole("button", { name: "Add parameter" }).focus();
  await page.keyboard.press("Enter");
  await expect(page.getByRole("textbox", { name: "Name of parameter 1" })).toBeFocused();
  await page.keyboard.type("where");
  await page.keyboard.press("Tab");
  await chooseByKeys(page, page.getByRole("combobox", { name: "Type of $where" }), "point");
  await page.keyboard.press("Tab");
  await expect(page.getByRole("combobox", { name: "System of $where" })).toBeFocused();
  await page.keyboard.press("Tab");
  await page.keyboard.type("52.3676");
  await page.keyboard.press("Tab");
  await page.keyboard.type("4.9041");

  await page.getByRole("button", { name: "Add parameter" }).focus();
  await page.keyboard.press("Enter");
  await page.keyboard.type("n");
  await page.keyboard.press("Tab");
  await chooseByKeys(page, page.getByRole("combobox", { name: "Type of $n" }), "integer");
  await page.keyboard.press("Tab");
  await page.keyboard.type("9007199254740993");

  const sent = querySent(page);
  await runIt(page);
  // Past 2^53 the integer goes out with every digit, where JSON.stringify would throw on the bigint
  const body = (await sent).postData()!;
  expect(body).toContain('"n":9007199254740993');
  expect(body).toContain('"where":{"$point":{"crs":"wgs-84","longitude":4.9041,"latitude":52.3676}}');
  await expect(page.getByRole("table", { name: "Results" }).getByRole("cell", { name: "52.3676, 4.9041" })).toBeVisible();
  // And comes back with every digit, where res.json() would round it to ...992
  await expect(page.getByRole("table", { name: "Results" }).getByRole("cell", { name: "9007199254740993" })).toBeVisible();
});

test("on a wide screen a point parameter takes one line, its coordinates labelled", async ({ page }) => {
  await open(page);
  await write(page, "RETURN $office AS office");
  await page.getByRole("button", { name: "Add parameter" }).click();
  await page.getByRole("textbox", { name: "Name of parameter 1" }).fill("office");
  await page.getByRole("combobox", { name: "Type of $office" }).click();
  await page.getByRole("option", { name: "point", exact: true }).click();
  await page.getByRole("textbox", { name: "Latitude of $office" }).fill("37.4419");
  await page.getByRole("textbox", { name: "Longitude of $office" }).fill("-122.143");
  const fields = [
    page.getByRole("textbox", { name: "Name of parameter 1" }),
    page.getByRole("combobox", { name: "Type of $office" }),
    page.getByRole("combobox", { name: "System of $office" }),
    page.getByRole("textbox", { name: "Latitude of $office" }),
    page.getByRole("textbox", { name: "Longitude of $office" }),
    page.getByRole("button", { name: "Remove $office" }),
  ];
  const middles = await Promise.all(fields.map(async (field) => {
    const box = (await field.boundingBox())!;
    return box.y + box.height / 2;
  }));
  for (const middle of middles) expect(Math.abs(middle - middles[0])).toBeLessThanOrEqual(2);
  // Left to right in the keyboard's order
  const lefts = await Promise.all(fields.map(async (field) => (await field.boundingBox())!.x));
  expect([...lefts].sort((a, b) => a - b)).toEqual(lefts);
  const row = page.locator(".gu-params-row").first();
  await expect(row.getByText("Latitude", { exact: true })).toBeVisible();
  await expect(row.getByText("Longitude", { exact: true })).toBeVisible();
  // One control's height and the row's padding, where the stacked row took three lines
  expect((await row.boundingBox())!.height).toBeLessThan(48);
});

test("a result integer past 2^53 shows and copies with every digit", async ({ page }) => {
  // Copies land here, in every browser, instead of on a clipboard the test can't read everywhere
  await page.addInitScript(() => {
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: { writeText: async (text: string) => void ((window as unknown as { copied: string[] }).copied ??= []).push(text) },
    });
  });
  await open(page);
  await run(page, "RETURN 9007199254740993 AS big, 42 AS small");
  const results = page.getByRole("table", { name: "Results" });
  await expect(results.getByRole("cell", { name: "9007199254740993" })).toBeVisible();
  await expect(results.getByRole("cell", { name: "42", exact: true })).toBeVisible();
  const panel = page.locator(".gu-results");
  await panel.getByRole("button", { name: "Copy CSV" }).click();
  await expect(panel.getByRole("button", { name: "Copied" })).toBeVisible();
  await panel.getByRole("button", { name: "Copy JSON" }).click();
  const copied = () => page.evaluate(() => (window as unknown as { copied?: string[] }).copied ?? []);
  await expect.poll(async () => (await copied()).length).toBe(2);
  const [csv, json] = await copied();
  expect(csv).toBe("big,small\r\n9007199254740993,42");
  // A JSON number with every digit, as the server sent it
  expect(json.replace(/\s/g, "")).toContain("[[9007199254740993,42]]");
  await page.getByRole("radio", { name: "JSON" }).click();
  await expect(page.locator(".gu-results-pre")).toContainText("9007199254740993,");
});

/** The graph stage's height in pixels. */
async function stageHeight(page: Page) {
  return (await page.locator(".st-stage").boundingBox())!.height;
}

test("on a wide screen and a tablet a run leaves the editor and its parameters open", async ({ page }) => {
  await open(page);
  await write(page, "RETURN $n AS n");
  await page.getByRole("button", { name: "Add parameter" }).click();
  await page.getByRole("textbox", { name: "Name of parameter 1" }).fill("n");
  await page.getByRole("textbox", { name: "Value of $n" }).fill("one");
  for (const viewport of [{ width: 1440, height: 900 }, { width: 768, height: 1024 }]) {
    await page.setViewportSize(viewport);
    await runIt(page);
    await expect(editor(page)).toBeVisible();
    await expect(page.getByRole("textbox", { name: "Value of $n" })).toHaveValue("one");
    await expect(foldLine(page)).toHaveCount(0);
  }
});

test.describe("on a phone", () => {
  test.use({ viewport: { width: 390, height: 844 } });

  async function openOnPhone(page: Page) {
    server = await startServer({ kind: "none" });
    await page.goto(server.base + "/studio/");
    // The connection's line is in the sidebar, a drawer at this width: the status bar says Ready
    await expect(page.locator(".gu-statusbar").getByText("Ready", { exact: true })).toBeVisible();
  }

  test("a run folds the editor and its parameters to one line, which runs again and opens them", async ({ page }) => {
    await openOnPhone(page);
    await run(page, SEED);
    await write(page, "MATCH (p:Person) WHERE p.age >= $min RETURN p, $team AS team");
    await page.getByRole("button", { name: "Add parameter" }).click();
    await page.getByRole("textbox", { name: "Name of parameter 1" }).fill("min");
    await page.getByRole("combobox", { name: "Type of $min" }).click();
    await page.getByRole("option", { name: "integer", exact: true }).click();
    await page.getByRole("spinbutton", { name: "Value of $min" }).fill("31");
    await page.getByRole("button", { name: "Add parameter" }).click();
    await page.getByRole("textbox", { name: "Name of parameter 2" }).fill("team");
    await page.getByRole("textbox", { name: "Value of $team" }).fill("Pied Piper");
    // Unfolded, the editor and two parameter rows left the graph 221 px of the 844
    expect(await stageHeight(page)).toBeLessThan(300);
    await runIt(page);

    // One line: the query's start, its parameter count and Run, which takes the focus the editor's Run had
    const line = foldLine(page);
    await expect(line).toHaveAttribute("aria-expanded", "false");
    await expect(line).toHaveAccessibleName("Edit query: MATCH (p:Person) WHERE p.age >= $min RETURN p, $team AS team, 2 parameters");
    await expect(line).toContainText("2 parameters");
    await expect(editor(page)).toBeHidden();
    await expect(page.getByRole("textbox", { name: "Value of $team" })).toBeHidden();
    await expect(runButton(page)).toBeFocused();
    expect(await stageHeight(page)).toBeGreaterThanOrEqual(500);

    // Run stays on the line, and runs the query with its parameters
    const sent = querySent(page);
    await runIt(page);
    expect((await sent).postData()).toContain('"min":31');
    await expect(line).toBeVisible();

    // The line opens the editor by keys, with focus in it and the parameters under it
    await line.focus();
    await page.keyboard.press("Enter");
    await expect(editor(page)).toBeFocused();
    await expect(page.getByRole("textbox", { name: "Value of $team" })).toHaveValue("Pied Piper");
    await expect(line).toHaveCount(0);

    // A failed run leaves it open, to fix the query
    await write(page, "MATCH (p RETURN p");
    await runButton(page).click();
    await expect(page.getByRole("alert").first()).toBeVisible();
    await expect(editor(page)).toBeFocused();
    await expect(line).toHaveCount(0);
  });

  test("a selection table starts folded to its head, and its toggle opens it", async ({ page }) => {
    await openOnPhone(page);
    await run(page, SEED);
    await run(page, "MATCH (p:Person) RETURN p");
    await needsCanvas(page);
    await page.keyboard.press("s");
    await lasso(page);
    await expect(strip(page)).toContainText("3 selected");
    const toggle = page.locator(".gu-shell-results").getByRole("button", { name: "Results", exact: true });
    await expect(toggle).toHaveAttribute("aria-expanded", "false");
    await expect(page.locator(".gu-shell-results").getByText("Selection", { exact: true })).toBeVisible();
    await expect(page.getByRole("table", { name: "Selected nodes" })).toHaveCount(0);
    // The folded editor and the folded table leave the graph most of the screen
    expect(await stageHeight(page)).toBeGreaterThanOrEqual(650);

    await toggle.click();
    await expect(toggle).toHaveAttribute("aria-expanded", "true");
    await expect(page.getByRole("table", { name: "Selected nodes" }).getByRole("row")).toHaveCount(4);
  });

  test("a selection leaves the graph in view, and Inspect opens and closes the inspector", async ({ page }) => {
    await openOnPhone(page);
    await run(page, SEED);
    await run(page, "MATCH (p:Person) RETURN p");
    const inspector = page.getByRole("complementary", { name: "Inspector" });
    await page.getByRole("table", { name: "Results" }).getByRole("button", { name: /Jared Dunn/ }).first().click();
    const inspect = page.getByRole("button", { name: "Inspect", exact: true });
    await expect(inspect).toHaveAttribute("aria-expanded", "false");
    await expect(inspector).toBeHidden();

    // By keys, so focus is on Inspect in every browser (a click focuses no button in WebKit)
    await inspect.focus();
    await page.keyboard.press("Enter");
    await expect(inspect).toHaveAttribute("aria-expanded", "true");
    await expect(inspector.getByText("Jared Dunn").first()).toBeVisible();

    // Closing it keeps the selection, and focus goes back to Inspect
    await inspector.getByRole("button", { name: "Close inspector" }).click();
    await expect(inspector).toBeHidden();
    await expect(inspect).toHaveAttribute("aria-expanded", "false");
    await expect(inspect).toBeFocused();

    // Escape on the stage clears the selection, and Inspect goes with it
    await inspect.click();
    await expect(inspector).toBeVisible();
    await page.keyboard.press("Escape");
    await expect(inspector).toBeHidden();
    await expect(inspect).toHaveCount(0);
  });
});

test("a parameter that does not read holds the run back and says why", async ({ page }) => {
  await open(page);
  await write(page, "RETURN 1 AS one");
  await page.getByRole("button", { name: "Add parameter" }).click();
  // A space makes no parameter name
  await page.getByRole("textbox", { name: "Name of parameter 1" }).fill("my name");
  await page.getByRole("textbox", { name: /^Value of/ }).fill("Jared");
  let asked = false;
  page.on("request", (req) => {
    if (new URL(req.url()).pathname === "/query") asked = true;
  });
  await runButton(page).click();
  await expect(page.getByText("A query parameter does not read yet; its row says why.").first()).toBeVisible();
  expect(asked).toBe(false);
});

test("a parameter that did not read holds no run back once its tab is left and opened again", async ({ page }) => {
  await open(page);
  await write(page, "RETURN 1 AS one");
  await page.getByRole("button", { name: "Add parameter" }).click();
  await page.getByRole("textbox", { name: "Name of parameter 1" }).fill("my name");
  await runButton(page).click();
  await expect(page.getByText("A query parameter does not read yet; its row says why.").first()).toBeVisible();

  // Back on the tab the part opens with the parameters that last read, here none, so nothing holds the run back
  const first = page.getByRole("tablist").getByRole("tab").first();
  await page.getByRole("button", { name: "New query tab" }).click();
  await first.click();
  await expect(page.getByRole("textbox", { name: "Name of parameter 1" })).toHaveCount(0);
  await runIt(page);
  await expect(page.getByText("A query parameter does not read yet; its row says why.")).toHaveCount(0);
});

test("a saved query keeps its parameters and opens with them", async ({ page }) => {
  await open(page);
  await run(page, SEED);
  await write(page, "MATCH (p:Person {name: $name}) RETURN p");
  await page.getByRole("button", { name: "Add parameter" }).click();
  await page.getByRole("textbox", { name: "Name of parameter 1" }).fill("name");
  await page.getByRole("textbox", { name: "Value of $name" }).fill("Jared Dunn");
  await runIt(page);
  await expect(graphLine(page)).toContainText("1 node · 0 edges");
  await page.getByRole("button", { name: "Save", exact: true }).click();
  const dialog = page.getByRole("dialog", { name: "Save query" });
  await dialog.getByLabel("Name").fill("find a person");
  await dialog.getByRole("button", { name: "Save query" }).click();

  // A new empty tab, then the saved query opens into it with its parameter
  await page.getByRole("button", { name: "New query tab" }).click();
  await expect(page.getByRole("textbox", { name: "Name of parameter 1" })).toHaveCount(0);
  await page.getByRole("list", { name: "Studio" }).getByRole("button", { name: "Saved queries", exact: true }).click();
  await page.getByRole("table", { name: "Saved queries" }).getByRole("button", { name: "Open" }).click();
  await expect(editor(page)).toContainText("MATCH (p:Person {name: $name}) RETURN p");
  await expect(page.getByRole("textbox", { name: "Name of parameter 1" })).toHaveValue("name");
  await expect(page.getByRole("textbox", { name: "Value of $name" })).toHaveValue("Jared Dunn");
  await runIt(page);
  await expect(graphLine(page)).toContainText("1 node · 0 edges");
});
