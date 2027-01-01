import { test, expect, type Page } from "@playwright/test";
import { startServer, type RunningServer } from "./server";

/**
 * Keyboard and focus on the Studio's interactive parts, as the Studio wires them: the query tabs in the top bar, a
 * dialog, the label style popover inside the narrow-screen sidebar, and the result view tabs.
 */

let server: RunningServer | undefined;

test.afterEach(async () => {
  await server?.stop();
  server = undefined;
});

const SEED =
  "INSERT (:Person {name: 'Richard Hendricks'})-[:KNOWS {since: 2014}]->(:Person {name: 'Jared Dunn'})";

async function open(page: Page, path = "/studio/") {
  server ??= await startServer({ kind: "none" });
  await page.goto(server.base + path);
  await expect(page.getByText("Connected", { exact: true })).toBeVisible();
}

const queryTabs = (page: Page) => page.getByRole("tablist", { name: "Query tabs" });

/** Runs a query in the active tab and waits for its answer. */
async function run(page: Page, query: string) {
  const box = page.getByRole("textbox", { name: "Query editor" });
  await box.click();
  await page.keyboard.press("ControlOrMeta+a");
  await page.keyboard.press("Delete");
  await box.pressSequentially(query);
  const answered = page.waitForResponse((res) => res.request().method() === "POST" && new URL(res.url()).pathname === "/query");
  await page.getByRole("button", { name: "Run", exact: true }).click();
  await answered;
  await expect(page.getByRole("button", { name: "Run", exact: true })).toBeVisible();
}

test("the query tabs move focus with the arrows and select with Enter; Tab leaves them", async ({ page }) => {
  await open(page);
  const tabs = queryTabs(page);
  const add = page.getByRole("button", { name: "New query tab" });
  await add.click();
  await add.click();
  const all = tabs.getByRole("tab");
  const count = await all.count();
  expect(count).toBeGreaterThanOrEqual(3);
  // A new tab is the selected one
  await expect(all.last()).toHaveAttribute("aria-selected", "true");

  await all.last().focus();
  await page.keyboard.press("Home");
  await expect(all.first()).toBeFocused();
  // Arrows only move focus; the selection waits for Enter
  await expect(all.last()).toHaveAttribute("aria-selected", "true");
  await page.keyboard.press("ArrowRight");
  await expect(all.nth(1)).toBeFocused();
  await expect(all.nth(1)).toHaveAttribute("aria-selected", "false");
  await page.keyboard.press("Enter");
  await expect(all.nth(1)).toHaveAttribute("aria-selected", "true");
  await expect(all.last()).toHaveAttribute("aria-selected", "false");
  await expect(all.nth(1)).toBeFocused();
  await page.keyboard.press("ArrowLeft");
  await expect(all.first()).toBeFocused();
  await page.keyboard.press("End");
  await expect(all.last()).toBeFocused();

  // One tab stop: Tab leaves the strip for New query tab, Shift+Tab comes back on the selected tab
  await page.keyboard.press("Tab");
  await expect(add).toBeFocused();
  await page.keyboard.press("Shift+Tab");
  await expect(all.nth(1)).toBeFocused();
  await expect(tabs.getByRole("tab", { selected: true })).toHaveCount(1);
});

test("Delete closes the focused query tab and keeps the focus in the strip", async ({ page }) => {
  await open(page);
  const all = queryTabs(page).getByRole("tab");
  await page.getByRole("button", { name: "New query tab" }).click();
  const count = await all.count();
  await all.last().focus();
  await page.keyboard.press("Delete");
  await expect(all).toHaveCount(count - 1);
  // The tab before the closed last one takes the focus and the selection
  await expect(all.last()).toBeFocused();
  await expect(queryTabs(page).getByRole("tab", { selected: true })).toHaveCount(1);
});

test("a query tab clicked or picked on a page opens the workbench on it", async ({ page }) => {
  await open(page);
  const all = queryTabs(page).getByRole("tab");
  const studio = page.getByRole("list", { name: "Studio" });
  const heading = page.getByRole("heading", { name: "Databases", level: 1 });

  // The tab that was active on the workbench: on a page no tab is selected, so clicking it is a selection
  await studio.getByRole("button", { name: "Databases", exact: true }).click();
  await expect(heading).toBeVisible();
  await expect(queryTabs(page).getByRole("tab", { selected: true })).toHaveCount(0);
  await all.first().click();
  await expect(page).toHaveURL(/\/studio\/?$/);
  await expect(heading).toHaveCount(0);
  await expect(all.first()).toHaveAttribute("aria-selected", "true");

  // Clicking the selected tab on the workbench keeps it there
  await all.first().click();
  await expect(page).toHaveURL(/\/studio\/?$/);
  await expect(all.first()).toHaveAttribute("aria-selected", "true");

  // From the keyboard: Enter on a tab
  await studio.getByRole("button", { name: "Databases", exact: true }).click();
  await expect(heading).toBeVisible();
  await all.first().focus();
  await page.keyboard.press("Enter");
  await expect(page).toHaveURL(/\/studio\/?$/);
  await expect(all.first()).toHaveAttribute("aria-selected", "true");
});

test("Escape closes the save dialog and gives the focus back to Save", async ({ page }) => {
  await open(page);
  const save = page.getByRole("button", { name: "Save", exact: true });
  // From the keyboard: a click does not focus a button in WebKit, so there would be no focus to give back
  await save.focus();
  await page.keyboard.press("Enter");
  const dialog = page.getByRole("dialog", { name: "Save query" });
  await expect(dialog).toBeVisible();
  await expect(dialog.getByLabel("Name")).toBeFocused();
  await page.keyboard.press("Escape");
  await expect(dialog).toBeHidden();
  await expect(save).toBeFocused();
});

test("Escape in the label style popover closes it and leaves the narrow sidebar open", async ({ page }) => {
  await open(page);
  await run(page, SEED);
  // Narrow enough for the sidebar to be a drawer; the status it holds is then out of sight, so after the load
  await page.setViewportSize({ width: 700, height: 900 });
  await page.getByRole("button", { name: "Open sidebar" }).click();
  const close = page.getByRole("button", { name: "Close sidebar" });
  await expect(close).toBeVisible();

  const swatch = page
    .getByRole("group", { name: "Schema · default" })
    .getByRole("button", { name: "Change style of Person" });
  await swatch.click();
  await expect(swatch).toHaveAttribute("aria-expanded", "true");
  const popover = page.getByRole("dialog", { name: "Person" });
  await expect(popover).toBeVisible();
  // Focus starts on the current colour
  await expect(popover.getByRole("radio", { checked: true }).first()).toBeFocused();

  await page.keyboard.press("Escape");
  await expect(popover).toHaveCount(0);
  await expect(swatch).toBeFocused();
  await expect(swatch).toHaveAttribute("aria-expanded", "false");
  // The Escape was the popover's: the sidebar drawer stays, and the next Escape closes it
  await expect(close).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(close).toBeHidden();
});

test("the result view tabs select with the arrows", async ({ page }) => {
  await open(page);
  await run(page, "MATCH (n) RETURN count(n) AS nodes");
  const views = page.getByRole("tablist", { name: "Result views" });
  const selected = views.getByRole("tab", { selected: true });
  await expect(selected).toHaveCount(1);
  const first = views.getByRole("tab").first();
  await first.click();
  await expect(first).toHaveAttribute("aria-selected", "true");
  await expect(first).toBeFocused();
  await page.keyboard.press("ArrowRight");
  const second = views.getByRole("tab").nth(1);
  await expect(second).toBeFocused();
  await expect(second).toHaveAttribute("aria-selected", "true");
  // The selected tab names the panel it shows
  const panel = await second.getAttribute("aria-controls");
  expect(panel).toBeTruthy();
  await expect(page.locator(`[id="${panel}"]`)).toHaveAttribute("role", "tabpanel");
});
