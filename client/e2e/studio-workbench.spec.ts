import { mkdtempSync, statSync } from "node:fs";
import { networkInterfaces, tmpdir } from "node:os";
import { join } from "node:path";
import { test, expect, type Page } from "@playwright/test";
import { startServer, type RunningServer } from "./server";

/**
 * The Studio's core loop on @grafeo-db/ui: write a query, run it, see the graph, the table and the inspector; the
 * pages and the way back; the database lifecycle. Selectors are roles, accessible names and the package's texts.
 */

let server: RunningServer | undefined;

test.afterEach(async () => {
  await server?.stop();
  server = undefined;
});

const SEED =
  "INSERT (:Person {name: 'Richard Hendricks'})-[:KNOWS {since: 2014}]->(:Person {name: 'Jared Dunn'})";

/** Opens the Studio, on a server without authentication unless the test started its own. */
async function open(page: Page, path = "/studio/") {
  server ??= await startServer({ kind: "none" });
  await page.goto(server.base + path);
  await expect(page.getByText("Connected", { exact: true })).toBeVisible();
}

function editor(page: Page) {
  return page.getByRole("textbox", { name: "Query editor" });
}

/** Replace the active tab's text and run it. */
async function run(page: Page, query: string) {
  const box = editor(page);
  await box.click();
  await page.keyboard.press("ControlOrMeta+a");
  await page.keyboard.press("Delete");
  await box.pressSequentially(query);
  // The run's answer, then the button back at "Run": the name is exact, since "Run" alone also matches "Running…".
  const answered = queryAnswered(page);
  await runButton(page).click();
  await answered;
  await expect(runButton(page)).toBeVisible();
}

/** The Run button while no query runs (exact: "Running…" contains "Run"). */
function runButton(page: Page) {
  return page.getByRole("button", { name: "Run", exact: true });
}

/** The next answer to a query run. */
function queryAnswered(page: Page) {
  return page.waitForResponse((res) => res.request().method() === "POST" && new URL(res.url()).pathname === "/query");
}

async function seed(page: Page) {
  await run(page, SEED);
  await run(page, "MATCH (a)-[r]->(b) RETURN a, r, b");
  await expect(page.getByText("2 nodes · 1 edge", { exact: false })).toBeVisible();
}

test("runs a query and shows its graph, table and inspector", async ({ page }) => {
  await open(page);
  await seed(page);

  const results = page.getByRole("table", { name: "Results" });
  await expect(results).toBeVisible();
  await expect(results.getByRole("row")).toHaveCount(2); // header and one row

  // A node cell selects its node, and the inspector shows it.
  await results.getByRole("button", { name: /Richard Hendricks/ }).first().click();
  await expect(page.getByRole("complementary", { name: "Inspector" }).getByText("Richard Hendricks").first()).toBeVisible();
});

test("a relationship cell selects its relationship, and the inspector shows it", async ({ page }) => {
  await open(page);
  await seed(page);
  await page.getByRole("table", { name: "Results" }).getByRole("button", { name: "KNOWS, Richard Hendricks to Jared Dunn" }).click();
  const inspector = page.getByRole("complementary", { name: "Inspector" });
  await expect(inspector.getByText("KNOWS").first()).toBeVisible();
  await expect(inspector.getByText("2014").first()).toBeVisible();
});

test("shows a failed query as an error once, never as an empty result", async ({ page }) => {
  await open(page);
  await run(page, "MATCH (n RETURN n");
  // In the graph area, the syntax error's marker in its own block; the status bar and the results only say it failed
  const error = page.getByRole("alert");
  await expect(error).toHaveCount(1);
  await expect(error.locator("pre")).toContainText("^");
  await expect(page.locator(".gu-statusbar").getByText("Query failed", { exact: true })).toBeVisible();
  await expect(page.getByText("No results: the query failed.")).toBeVisible();
  await expect(page.getByRole("table", { name: "Results" })).toHaveCount(0);
});

test("a write without rows says what it changed", async ({ page }) => {
  await open(page);
  await run(page, SEED);
  await expect(page.getByText("Created 2 nodes and 1 relationship.")).toBeVisible();
});

test("explains a query in the plan view", async ({ page }) => {
  await open(page);
  await run(page, "MATCH (n) RETURN n");
  await page.getByRole("button", { name: "Explain" }).click();
  await expect(page.getByText(/NodeScan/).first()).toBeVisible();
});

test("keeps the workbench across a page and back", async ({ page }) => {
  await open(page);
  await seed(page);
  const studio = page.getByRole("list", { name: "Studio" });

  await studio.getByRole("button", { name: "Databases", exact: true }).click();
  await expect(page.getByRole("heading", { name: "Databases", level: 1 })).toBeVisible();
  await expect(page.getByRole("table", { name: "Databases" })).toBeVisible();

  await studio.getByRole("button", { name: "Query", exact: true }).click();
  await expect(editor(page)).toContainText("MATCH (a)-[r]->(b) RETURN a, r, b");
  await expect(page.getByText("2 nodes · 1 edge", { exact: false })).toBeVisible();
});

test("an example opens in a new tab when the active one holds text", async ({ page }) => {
  await open(page);
  const tabs = page.getByRole("tablist");
  const before = await tabs.getByRole("tab").count();
  await page.getByRole("list", { name: "Examples" }).getByRole("button", { name: "Count nodes" }).click();
  await expect(tabs.getByRole("tab")).toHaveCount(before + 1);
  await expect(editor(page)).toContainText("count(n)");
});

test("an example runs in the tab's language when it has a version in it", async ({ page }) => {
  await open(page);
  const language = page.getByRole("combobox", { name: "Query language" });
  await language.click();
  await page.getByRole("option", { name: "Cypher" }).click();
  await page.getByRole("list", { name: "Examples" }).getByRole("button", { name: "Insert two people" }).click();
  await expect(editor(page)).toContainText("CREATE (:Person");
  await expect(language).toHaveText(/Cypher/);
});

test("an RDF database opens on SPARQL", async ({ page }) => {
  await open(page);
  await page.request.post(`${server!.base}/db`, { data: { name: "triples", database_type: "Rdf" } });
  await page.evaluate(() => window.dispatchEvent(new Event("focus")));
  await page.getByRole("list", { name: "Databases" }).getByRole("button", { name: "triples", exact: true }).click();
  await expect(page.getByRole("combobox", { name: "Query language" })).toHaveText(/SPARQL/);
  await expect(editor(page)).toContainText("SELECT ?s ?p ?o WHERE");
  // And back on a property graph, GQL
  await page.getByRole("list", { name: "Databases" }).getByRole("button", { name: "default", exact: true }).click();
  await expect(page.getByRole("combobox", { name: "Query language" })).toHaveText(/GQL/);
  await expect(editor(page)).toContainText("MATCH (n) RETURN n LIMIT 25");
});

test("saves a query and lists it under Saved queries", async ({ page }) => {
  await open(page);
  await run(page, "MATCH (n) RETURN count(n) AS nodes");
  await page.getByRole("button", { name: "Save", exact: true }).click();
  const dialog = page.getByRole("dialog", { name: "Save query" });
  // The field opens with the tab's name
  await expect(dialog.getByLabel("Name")).toHaveValue("Query 1");
  await dialog.getByLabel("Name").fill("count everything");
  await dialog.getByRole("button", { name: "Save query" }).click();

  await page.getByRole("list", { name: "Studio" }).getByRole("button", { name: "Saved queries", exact: true }).click();
  const saved = page.getByRole("table", { name: "Saved queries" });
  await expect(saved.getByText("count everything")).toBeVisible();

  // Survives a reload: kept in this browser.
  await page.reload();
  await expect(page.getByRole("table", { name: "Saved queries" }).getByText("count everything")).toBeVisible();

  // Opened, it names its tab
  await page.getByRole("table", { name: "Saved queries" }).getByRole("button", { name: "Open" }).click();
  await expect(page.getByRole("tablist").getByRole("tab", { name: /count everything/ })).toBeVisible();
  await expect(editor(page)).toContainText("MATCH (n) RETURN count(n) AS nodes");
});

test("creates a database with a name alone, queries it, and deletes it", async ({ page }) => {
  // No request fails along the way: backups are off on this server, so they are not asked for, and the database is
  // not asked for once it is deleted.
  const failed: string[] = [];
  page.on("response", (res) => {
    if (res.status() >= 400) failed.push(`${res.request().method()} ${new URL(res.url()).pathname} ${res.status()}`);
  });
  await open(page, "/studio/databases");
  await page.getByRole("button", { name: "New database" }).click();
  const dialog = page.getByRole("dialog", { name: "New database" });
  // Every other option holds the server's default, so the name alone is enough.
  await dialog.getByText("More options").click();
  await expect(dialog.getByLabel("Memory limit (MB)")).toHaveValue("512");
  await dialog.getByLabel("Name").fill("hooli");
  await dialog.getByRole("button", { name: "Create database" }).click();

  // The new database opens its details and joins the sidebar list.
  await expect(page.getByRole("heading", { name: /hooli/, level: 1 })).toBeVisible();
  const list = page.getByRole("list", { name: "Databases" });
  await expect(list.getByRole("button", { name: "hooli", exact: true })).toBeVisible();

  // Delete asks for the name before it enables.
  await page.getByRole("button", { name: "Delete database" }).click();
  const confirm = page.getByRole("alertdialog", { name: "Delete hooli?" });
  const destroy = confirm.getByRole("button", { name: "Delete database" });
  await expect(destroy).toBeDisabled();
  await confirm.getByRole("textbox").fill("hooli");
  const sized = page.waitForResponse((res) => new URL(res.url()).pathname === "/db/default/stats");
  await destroy.click();

  await expect(page.getByRole("heading", { name: "Databases", level: 1 })).toBeVisible();
  await expect(list.getByRole("button", { name: "hooli", exact: true })).toHaveCount(0);
  // The databases page asked for the sizes of those still there, and only those
  await sized;
  expect(failed).toEqual([]);
});

test("databases made elsewhere show when the Studio is looked at again", async ({ page }) => {
  await open(page);
  const list = page.getByRole("list", { name: "Databases" });
  await page.request.post(`${server!.base}/db`, { data: { name: "made-elsewhere" } });
  await page.request.post(`${server!.base}/query`, { data: { query: SEED } });
  await page.evaluate(() => window.dispatchEvent(new Event("focus")));
  await expect(list.getByRole("button", { name: "made-elsewhere", exact: true })).toBeVisible();
  await expect(list.getByRole("button", { name: "default", exact: true })).toContainText("2 n · 1 e");

  // The Databases page asks again when it opens
  await page.request.post(`${server!.base}/db`, { data: { name: "made-later" } });
  await page.getByRole("list", { name: "Studio" }).getByRole("button", { name: "Databases", exact: true }).click();
  await expect(page.getByRole("table", { name: "Databases" }).getByText("made-later")).toBeVisible();
});

test("a database made with a name alone on a persistent server is persistent", async ({ page }) => {
  await startPersistent();
  await open(page, "/studio/databases");
  await page.getByRole("button", { name: "New database" }).click();
  const dialog = page.getByRole("dialog", { name: "New database" });
  await dialog.getByText("More options").click();
  // In memory stays a choice
  const mode = dialog.getByRole("combobox", { name: "Mode" });
  await expect(mode).toHaveText(/Persistent/);
  await expect(mode).toBeEnabled();
  await expect(dialog.getByRole("checkbox", { name: "Write-ahead log" })).toBeChecked();
  await dialog.getByLabel("Name").fill("hooli");
  await dialog.getByRole("button", { name: "Create database" }).click();
  await expect(page.getByRole("heading", { name: /hooli/, level: 1 })).toContainText("Persistent");
  const info = await (await page.request.get(`${server!.base}/db/hooli`)).json();
  expect(info.storage_mode).toBe("persistent");
});

test("the first tab keeps its text across a reload and a browser restart", async ({ browser }) => {
  server = await startServer({ kind: "none" });
  // A fresh browser: nothing stored yet
  const first = await browser.newContext();
  const page = await first.newPage();
  await open(page);
  const box = editor(page);
  await box.click();
  await page.keyboard.press("ControlOrMeta+a");
  await page.keyboard.press("Delete");
  await box.pressSequentially("MATCH (p:Person) RETURN p.name");
  await page.reload();
  await expect(editor(page)).toContainText("MATCH (p:Person) RETURN p.name");

  // A named second tab with its own text
  await page.getByRole("button", { name: "New query tab" }).click();
  await editor(page).click();
  await editor(page).pressSequentially("RETURN 2 AS two");
  const second = page.getByRole("tablist").getByRole("tab").nth(1);
  await second.dblclick();
  await page.keyboard.press("ControlOrMeta+a");
  await page.keyboard.type("drafts");
  await page.keyboard.press("Enter");

  // A restart keeps what the browser keeps across sessions, and drops its session storage
  const kept = await first.storageState();
  await first.close();
  const restarted = await browser.newContext({ storageState: kept });
  const again = await restarted.newPage();
  await open(again);
  const tabs = again.getByRole("tablist");
  await tabs.getByRole("tab", { name: /drafts/ }).click();
  await expect(editor(again)).toContainText("RETURN 2 AS two");
  await tabs.getByRole("tab").first().click();
  await expect(editor(again)).toContainText("MATCH (p:Person) RETURN p.name");
  await restarted.close();
});

test("the browser draws its own parts, the scrollbars too, in the theme", async ({ page }) => {
  await open(page);
  const scheme = () => page.evaluate(() => getComputedStyle(document.documentElement).colorScheme);
  expect(await scheme()).toBe("dark");
  await page.getByRole("button", { name: /light/i }).first().click();
  expect(await scheme()).toBe("light");
});

test("remembers the theme across a reload", async ({ page }) => {
  await open(page);
  const theme = () => page.evaluate(() => document.documentElement.dataset.theme);
  expect(await theme()).toBe("dark");
  await page.getByRole("button", { name: /light/i }).first().click();
  expect(await theme()).toBe("light");
  await page.reload();
  expect(await theme()).toBe("light");
});

test("old addresses lead to the new pages", async ({ page }) => {
  await open(page, "/studio/admin/tokens");
  await expect(page).toHaveURL(/\/studio\/tokens$/);
  await open(page, "/studio/admin/backups");
  await expect(page).toHaveURL(/\/studio\/databases$/);
});

test("a server without credentials has no token management to show, and is not asked for it", async ({ page }) => {
  // /health says the server keeps no tokens, so the Studio never asks for the list (which answered 400).
  const asked: string[] = [];
  page.on("request", (req) => {
    if (new URL(req.url()).pathname === "/admin/tokens") asked.push(req.method());
  });
  const healthAnswered = page.waitForResponse((res) => new URL(res.url()).pathname === "/health");
  await open(page);
  await healthAnswered;
  await expect(page.getByRole("list", { name: "Studio" }).getByRole("button", { name: "Databases" })).toBeVisible();
  await expect(page.getByRole("list", { name: "Studio" }).getByRole("button", { name: "API tokens" })).toHaveCount(0);
  expect(asked).toEqual([]);
});

test("creates a token, shows it once, counts it, and revokes it", async ({ browser }) => {
  const dir = mkdtempSync(join(tmpdir(), "grafeo-e2e-"));
  server = await startServer({ kind: "basic", user: "admin", password: "secret" }, ["--data-dir", dir]);
  const context = await browser.newContext({ httpCredentials: { username: "admin", password: "secret" } });
  const page = await context.newPage();
  await open(page);
  const entry = page.getByRole("list", { name: "Studio" }).getByRole("button", { name: "API tokens" });
  await entry.click();
  await expect(page.getByText("No tokens yet. New token creates one and shows it once.")).toBeVisible();

  await page.getByRole("button", { name: "New token" }).click();
  const dialog = page.getByRole("dialog", { name: "New token" });
  await dialog.getByLabel("Name").fill("ci-pipeline");
  // The kit's select: a button with a listbox, not a native select
  await dialog.getByRole("combobox", { name: "Role" }).click();
  await page.getByRole("option", { name: /^read-write/ }).click();
  await dialog.getByRole("button", { name: "Create token" }).click();

  const reveal = page.getByRole("region", { name: "New token" });
  await expect(reveal.getByText("Copy the token now. It is shown only this once.")).toBeVisible();
  const table = page.getByRole("table", { name: "API tokens" });
  await expect(table.getByText("ci-pipeline")).toBeVisible();
  await expect(entry).toHaveAccessibleDescription("1");

  await reveal.getByRole("button", { name: "Done" }).click();
  await expect(reveal).toHaveCount(0);

  await table.getByRole("button", { name: "Revoke" }).click();
  await page.getByRole("alertdialog", { name: "Revoke ci-pipeline?" }).getByRole("button", { name: "Revoke token" }).click();
  await expect(page.getByText("No tokens yet. New token creates one and shows it once.")).toBeVisible();
  await expect(entry).toHaveAccessibleDescription("0");
  await context.close();
});

test("Ctrl+Up and Ctrl+Down step through the history and give the draft back", async ({ page }) => {
  await open(page);
  await run(page, "MATCH (n) RETURN n LIMIT 1");
  await run(page, "MATCH (n) RETURN n LIMIT 2");
  const box = editor(page);
  await box.click();
  await page.keyboard.press("ControlOrMeta+a");
  await page.keyboard.press("Delete");
  await box.pressSequentially("draft in progress");

  await page.keyboard.press("Control+ArrowUp");
  await expect(box).toContainText("LIMIT 2");
  await page.keyboard.press("Control+ArrowUp");
  await expect(box).toContainText("LIMIT 1");
  await page.keyboard.press("Control+ArrowDown");
  await expect(box).toContainText("LIMIT 2");
  await page.keyboard.press("Control+ArrowDown");
  await expect(box).toContainText("draft in progress");
});

test("a write shows in the sidebar's schema without a reload", async ({ page }) => {
  await open(page);
  const schema = page.getByRole("group", { name: "Schema · default" });
  await expect(schema.getByText("Person")).toHaveCount(0);
  await run(page, SEED);
  await expect(schema.getByText("Person")).toBeVisible();
  await expect(schema.getByText("KNOWS")).toBeVisible();
});

test("the default database cannot be deleted", async ({ page }) => {
  await open(page, "/studio/databases/default");
  await expect(page.getByText("The default database cannot be deleted; the server always keeps it.")).toBeVisible();
  await expect(page.getByRole("button", { name: "Delete database" })).toBeDisabled();
});

test("an answer for the database left behind is not shown under the new one", async ({ page }) => {
  await open(page);
  await page.request.post(`${server!.base}/db`, { data: { name: "hooli" } });
  await page.reload();
  await run(page, SEED);
  await expect(page.getByText("2 nodes · 1 edge", { exact: false })).toHaveCount(0);

  // The next query answers slowly; the database changes while it runs.
  await page.route("**/query", async (route) => {
    await new Promise((resolve) => setTimeout(resolve, 1500));
    await route.continue();
  });
  const box = editor(page);
  await box.click();
  await page.keyboard.press("ControlOrMeta+a");
  await page.keyboard.press("Delete");
  await box.pressSequentially("MATCH (a)-[r]->(b) RETURN a, r, b");
  const answered = queryAnswered(page);
  await runButton(page).click();
  await expect(page.getByRole("button", { name: "Running…" })).toBeVisible();
  await page.getByRole("list", { name: "Databases" }).getByRole("button", { name: "hooli", exact: true }).click();
  await expect(page.getByText("database: hooli")).toBeVisible();
  // The slow answer arrives for the database left behind; the Studio settles without showing it.
  await answered;
  await expect(runButton(page)).toBeVisible();
  await expect(page.getByText("2 nodes · 1 edge", { exact: false })).toHaveCount(0);
  await expect(page.getByRole("table", { name: "Results" })).toHaveCount(0);
});

test("picking a database by keyboard keeps the focus on it", async ({ page }) => {
  await open(page);
  await page.request.post(`${server!.base}/db`, { data: { name: "hooli" } });
  await page.reload();
  const list = page.getByRole("list", { name: "Databases" });
  await list.getByRole("button", { name: "hooli", exact: true }).focus();
  await page.keyboard.press("Enter");
  await expect(page.getByText("database: hooli")).toBeVisible();
  await expect(list.getByRole("button", { name: "hooli", exact: true })).toBeFocused();
});

/** Marks a DOM node, to tell later whether it is still the same one (nothing remounted). */
async function mark(page: Page, selector: string) {
  await page.locator(selector).first().evaluate((el) => el.setAttribute("data-e2e-mark", "kept"));
}

test("a page visit keeps the graph as it was", async ({ page }) => {
  await open(page);
  await seed(page);
  // The graph view's own element: present with or without WebGL (a browser without it, such as headless Firefox on
  // CI, shows the written note instead of a canvas). A remount would replace it, mark and all.
  await mark(page, ".gu-shell-main .gu-graph");
  const canvases = await page.locator(".gu-shell-main .gu-graph canvas").count();
  if (canvases > 0) await mark(page, ".gu-shell-main .gu-graph canvas");
  const studio = page.getByRole("list", { name: "Studio" });
  await studio.getByRole("button", { name: "Databases", exact: true }).click();
  await expect(page.getByRole("heading", { name: "Databases", level: 1 })).toBeVisible();
  await studio.getByRole("button", { name: "Query", exact: true }).click();
  // The same graph view (and canvas, where there is one): hidden, not drawn and laid out again.
  await expect(page.locator('.gu-shell-main .gu-graph[data-e2e-mark="kept"]')).toHaveCount(1);
  if (canvases > 0) {
    await expect(page.locator('.gu-shell-main .gu-graph canvas[data-e2e-mark="kept"]')).toHaveCount(1);
  }
  await expect(page.getByText("2 nodes · 1 edge", { exact: false })).toBeVisible();
});

test("the graph's layout worker and its WebAssembly load from the Studio's assets", async ({ page, context, browserName }) => {
  test.skip(browserName !== "chromium", "Chromium reports a worker's own requests; the files are the same in every browser");
  // The wasm is fetched by the worker, so its answer is the context's, not the page's
  const assets: string[] = [];
  context.on("response", (res) => {
    const path = new URL(res.url()).pathname;
    if (/worker|\.wasm$/.test(path)) assets.push(`${path} ${res.status()} ${res.headers()["content-type"]}`);
  });
  await open(page);
  await seed(page);
  await expect
    .poll(() => assets)
    .toEqual(
      expect.arrayContaining([
        expect.stringMatching(/^\/studio\/assets\/engine-wasm\.worker-[^/ ]+\.js 200 \S*javascript/),
        expect.stringMatching(/^\/studio\/assets\/kosmeo_bg-[^/ ]+\.wasm 200 application\/wasm$/),
      ]),
    );
});

test("switching database keeps the workbench mounted", async ({ page }) => {
  await open(page);
  await page.request.post(`${server!.base}/db`, { data: { name: "hooli" } });
  await page.reload();
  await mark(page, ".gu-shell");
  const list = page.getByRole("list", { name: "Databases" });
  await list.getByRole("button", { name: "hooli", exact: true }).click();
  await expect(page.getByText("database: hooli")).toBeVisible();
  await expect(page.locator('.gu-shell[data-e2e-mark="kept"]')).toHaveCount(1);
  await expect(page.getByRole("group", { name: "Schema · hooli" })).toBeVisible();
});

test("a query tab can be renamed, and keeps its name", async ({ page }) => {
  await open(page);
  const tab = page.getByRole("tablist").getByRole("tab").first();
  await tab.dblclick();
  await page.keyboard.press("ControlOrMeta+a");
  await page.keyboard.type("hooli growth");
  await page.keyboard.press("Enter");
  await expect(page.getByRole("tablist").getByRole("tab", { name: /hooli growth/ })).toBeVisible();
  await page.reload();
  await expect(page.getByRole("tablist").getByRole("tab", { name: /hooli growth/ })).toBeVisible();
});

test("results copy as JSON, as the server sent them, also from the table view", async ({ page, context, browserName }) => {
  await open(page);
  await seed(page);
  const panel = page.locator(".gu-results");
  await expect(panel.getByRole("button", { name: "Copy JSON" })).toBeVisible();
  if (browserName === "chromium") {
    await context.grantPermissions(["clipboard-read", "clipboard-write"]);
    await panel.getByRole("button", { name: "Copy JSON" }).click();
    const copied = await page.evaluate(() => navigator.clipboard.readText());
    // The server's own shape, not the graph shape the parts draw.
    expect(copied).toContain("_labels");
    expect(copied).toContain("Richard Hendricks");
  }
  // The main area showing the table hides the panel, and offers the copies itself.
  await page.getByRole("radio", { name: "Table" }).click();
  await expect(page.locator(".st-main-copy").getByRole("button", { name: "Copy JSON" })).toBeVisible();
  await expect(page.locator(".st-main-copy").getByRole("button", { name: "Copy CSV" })).toBeVisible();
});

/** Answers the page's `method` requests to `url` with a 500 and the server's `detail`. */
function failWith(page: Page, url: string, detail: string, method = "GET") {
  return page.route(url, (route) =>
    route.request().method() !== method
      ? route.fallback()
      : route.fulfill({ status: 500, contentType: "application/json", body: JSON.stringify({ error: "internal", detail }) }),
  );
}

/** A server that keeps its databases and backups on disk, without authentication unless asked. */
async function startPersistent(auth: Parameters<typeof startServer>[0] = { kind: "none" }, host?: string) {
  const dir = mkdtempSync(join(tmpdir(), "grafeo-e2e-"));
  server = await startServer(auth, ["--data-dir", join(dir, "data"), "--backup-dir", join(dir, "backups")], host);
  return server;
}

test("the new database dialog works by keyboard", async ({ page }) => {
  await open(page, "/studio/databases");
  await page.getByRole("button", { name: "New database" }).click();
  const dialog = page.getByRole("dialog", { name: "New database" });
  const name = dialog.getByLabel("Name");
  await expect(name).toBeFocused();
  await page.keyboard.type("hooli");
  // Tab to the fold, Enter opens it, Tab to the type: the kit's select opens on Enter and picks with the arrows
  await page.keyboard.press("Tab");
  await expect(dialog.getByRole("button", { name: "More options" })).toBeFocused();
  await page.keyboard.press("Enter");
  await page.keyboard.press("Tab");
  const type = dialog.getByRole("combobox", { name: "Type" });
  await expect(type).toBeFocused();
  await page.keyboard.press("Enter");
  await expect(page.getByRole("option", { name: /^RDF/ })).toBeVisible();
  await page.keyboard.press("ArrowDown");
  await page.keyboard.press("Enter");
  await expect(type).toHaveText(/RDF/);
  // Escape closes an open list and leaves the dialog open
  await page.keyboard.press("Enter");
  await expect(page.getByRole("option", { name: /^LPG/ })).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(page.getByRole("option", { name: /^LPG/ })).toHaveCount(0);
  await expect(dialog).toBeVisible();
  // Space toggles a checkbox
  const backward = dialog.getByRole("checkbox", { name: "Backward edges" });
  await backward.focus();
  await page.keyboard.press("Space");
  await expect(backward).not.toBeChecked();
  // Enter in a field submits the dialog
  await name.focus();
  await page.keyboard.press("Enter");
  await expect(page.getByRole("heading", { name: /hooli/, level: 1 })).toContainText("RDF");
});

test("a token's role and databases are picked by keyboard", async ({ browser }) => {
  server = await startPersistent({ kind: "basic", user: "admin", password: "secret" });
  const context = await browser.newContext({ httpCredentials: { username: "admin", password: "secret" } });
  const page = await context.newPage();
  await open(page, "/studio/tokens");
  await page.getByRole("button", { name: "New token" }).click();
  const dialog = page.getByRole("dialog", { name: "New token" });
  await expect(dialog.getByLabel("Name")).toBeFocused();
  await page.keyboard.type("ci-pipeline");
  await page.keyboard.press("Tab");
  await expect(dialog.getByRole("combobox", { name: "Role" })).toBeFocused();
  await page.keyboard.press("Enter");
  await page.keyboard.press("ArrowDown");
  await page.keyboard.press("Enter");
  await expect(dialog.getByRole("combobox", { name: "Role" })).toHaveText(/read-write/);
  await page.keyboard.press("Tab");
  await expect(dialog.getByRole("checkbox", { name: "default" })).toBeFocused();
  await page.keyboard.press("Space");
  await dialog.getByLabel("Name").focus();
  await page.keyboard.press("Enter");
  const row = page.getByRole("table", { name: "API tokens" }).getByRole("row", { name: /ci-pipeline/ });
  await expect(row).toContainText("read-write");
  await expect(row).toContainText("default");
  await context.close();
});

test("a backup is taken by keyboard and its epoch picked from the backups", async ({ page }) => {
  await startPersistent();
  await page.goto(`${server!.base}/studio/databases/default`);
  await page.request.post(`${server!.base}/query`, { data: { query: SEED } });
  const backUp = page.getByRole("button", { name: "Back up now" });
  await backUp.focus();
  await page.keyboard.press("Enter");
  const dialog = page.getByRole("dialog", { name: "Back up default" });
  await expect(dialog.getByLabel("Label (optional)")).toBeFocused();
  // A label the server refuses is said before it is sent
  await page.keyboard.type("pre import");
  await expect(dialog.getByLabel("Label (optional)")).toHaveAttribute("aria-invalid", "true");
  await expect(dialog.getByRole("button", { name: "Back up now" })).toBeDisabled();
  await page.keyboard.press("ControlOrMeta+a");
  await page.keyboard.type("pre-import");
  await page.keyboard.press("Enter");
  await expect(page.getByRole("status").filter({ hasText: "Backup pre-import of default is on the server." })).toBeVisible();

  // The epoch starts at the backup's; another epoch presses no backup, and the backup picks its epoch again
  const epoch = page.getByLabel("Epoch");
  const reach = await epoch.inputValue();
  expect(Number(reach)).toBeGreaterThan(0);
  const pick = page.getByRole("group", { name: "Backups" }).getByRole("button", { name: /pre-import/ });
  await expect(pick).toHaveAttribute("aria-pressed", "true");
  await epoch.fill("0");
  await expect(pick).toHaveAttribute("aria-pressed", "false");
  await pick.focus();
  await page.keyboard.press("Space");
  await expect(epoch).toHaveValue(reach);
});

test("the graph switches between 2D, 2.5D and 3D and keeps its layout", async ({ page }) => {
  await open(page);
  await seed(page);
  const layout = page.getByRole("combobox", { name: "Layout" });
  await layout.click();
  await page.getByRole("option", { name: "Tree" }).click();
  await expect(layout).toHaveText("Tree");
  for (const dimension of ["2.5D", "3D", "2D"]) {
    await page.getByRole("radio", { name: dimension, exact: true }).click();
    await expect(page.getByRole("radio", { name: dimension, exact: true })).toBeChecked();
  }
  await expect(layout).toHaveText("Tree");
});

test("points and timestamps read as places and dates, and located nodes go on the map", async ({ page }) => {
  await open(page);
  await run(page, "RETURN point({latitude: 52.3676, longitude: 4.9041}) AS place, current_timestamp() AS at");
  const results = page.getByRole("table", { name: "Results" });
  await expect(results.getByRole("cell", { name: "52.3676, 4.9041" })).toBeVisible();
  await expect(results.getByRole("cell", { name: /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}\.\d{6}Z$/ })).toBeVisible();
  // The JSON view keeps the values as the server sent them
  await page.getByRole("radio", { name: "JSON" }).click();
  await expect(page.locator(".st-main-json")).toContainText("$point");
  await page.getByRole("radio", { name: "Graph" }).click();

  // With located nodes drawn, the stage offers 2D and 3D, and no 2.5D
  await run(page, "INSERT (:City {name: 'Lisbon', location: point({latitude: 38.7223, longitude: -9.1393})})");
  await run(page, "MATCH (c:City) RETURN c");
  await expect(page.getByRole("radio", { name: "3D", exact: true })).toBeVisible();
  await expect(page.getByRole("radio", { name: "2.5D", exact: true })).toHaveCount(0);
});

test("a query's warnings show with their code", async ({ page }) => {
  await open(page);
  await run(page, "RETURN [1] + [2] AS joined");
  await expect(page.getByText(/on two lists is deprecated/)).toBeVisible();
  await expect(page.getByText("01X02", { exact: true })).toBeVisible();
});

test("the new database dialog says when the server's options did not load", async ({ page }) => {
  server = await startServer({ kind: "none" });
  await failWith(page, "**/system/resources", "resources broke");
  await open(page, "/studio/databases");
  await page.getByRole("button", { name: "New database" }).click();
  await expect(page.getByRole("dialog", { name: "New database" }).getByRole("alert")).toContainText(
    "The server's options did not load (resources broke)",
  );
});

test("the databases page names a database whose sizes did not load", async ({ page }) => {
  server = await startServer({ kind: "none" });
  await failWith(page, "**/db/default/stats", "stats broke");
  await open(page, "/studio/databases");
  await expect(page.getByRole("alert").filter({ hasText: "The sizes did not load for default (stats broke)." })).toBeVisible();
});

test("the sidebar says why the database list and the schema did not load", async ({ page }) => {
  server = await startServer({ kind: "none" });
  await failWith(page, "**/db", "list broke");
  await failWith(page, "**/db/default/schema", "schema broke");
  await page.goto(`${server.base}/studio/`);
  await expect(page.getByRole("alert").filter({ hasText: "The database list did not load: list broke" })).toBeVisible();
  await expect(page.getByRole("alert").filter({ hasText: "The schema did not load: schema broke" })).toBeVisible();
});

test("a database page says a tiers failure as an alert and a refused log as a note", async ({ page }) => {
  await startPersistent();
  await failWith(page, "**/admin/default/storage-tiers", "tiers broke");
  await page.route("**/admin/default/wal", (route) =>
    route.fulfill({ status: 403, contentType: "application/json", body: JSON.stringify({ error: "forbidden", detail: null }) }),
  );
  await page.goto(`${server!.base}/studio/databases/default`);
  await expect(page.getByRole("alert").filter({ hasText: "The storage tiers did not load: tiers broke" })).toBeVisible();
  await expect(page.getByRole("status").filter({ hasText: "The write-ahead log figures are not shown." })).toBeVisible();
  await expect(page.getByRole("alert").filter({ hasText: "Some details did not load" })).toHaveCount(0);
});

test("the third-party notices are served beside the font licences", async ({ page }) => {
  server = await startServer({ kind: "none" });
  const res = await page.request.get(`${server.base}/studio/licenses/THIRD-PARTY.txt`);
  expect(res.status()).toBe(200);
  const text = await res.text();
  expect(text).toContain("Third-party notices for Grafeo Studio");
  expect(text).toMatch(/^@grafeo-db\/ui@\S+ \(Apache-2\.0\)$/m);
  expect(text).toMatch(/^react@\S+ \(MIT\)$/m);
});

test("a backup downloads on a plain-HTTP LAN address behind Basic auth", async ({ browser }) => {
  // The download goes through fetch with the Studio's marker, whose refusal carries the Basic challenge the browser
  // answers with the login it holds. A link's navigation carried neither, and WebKit's download failed (Unauthorized).
  const lan = Object.values(networkInterfaces())
    .flat()
    .find((a) => a?.family === "IPv4" && !a.internal)?.address;
  test.skip(!lan, "no non-loopback IPv4 address on this machine");
  await startPersistent({ kind: "basic", user: "admin", password: "secret" }, lan);
  const context = await browser.newContext({ httpCredentials: { username: "admin", password: "secret" }, acceptDownloads: true });
  const page = await context.newPage();
  await open(page, "/studio/databases/default");
  expect(await page.evaluate(() => window.isSecureContext)).toBe(false);
  await page.getByRole("button", { name: "Back up now" }).click();
  await page.getByRole("dialog", { name: "Back up default" }).getByRole("button", { name: "Back up now" }).click();
  const table = page.getByRole("table", { name: "Backups" });
  const downloaded = page.waitForEvent("download");
  // A link still, reached and followed by keyboard
  await table.getByRole("link", { name: "Download" }).first().focus();
  await page.keyboard.press("Enter");
  const download = await downloaded;
  expect(await download.failure()).toBeNull();
  expect(download.suggestedFilename()).toMatch(/\.grafeo$/);
  expect(statSync(await download.path()).size).toBeGreaterThan(0);
  await context.close();
});

test("a backup downloads on a token-only server", async ({ page }) => {
  // A token goes only with the Studio's own calls; a plain link could never carry it.
  await startPersistent({ kind: "token", token: "e2e-token" });
  await page.goto(`${server!.base}/studio/databases/default`);
  await page.getByLabel("API token").fill("e2e-token");
  await page.getByRole("button", { name: "Sign in", exact: true }).click();
  await page.getByRole("button", { name: "Back up now" }).click();
  await page.getByRole("dialog", { name: "Back up default" }).getByRole("button", { name: "Back up now" }).click();
  const downloaded = page.waitForEvent("download");
  await page.getByRole("table", { name: "Backups" }).getByRole("link", { name: "Download" }).first().click();
  const download = await downloaded;
  expect(await download.failure()).toBeNull();
  expect(download.suggestedFilename()).toMatch(/\.grafeo$/);
  expect(statSync(await download.path()).size).toBeGreaterThan(0);
});
