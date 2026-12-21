import { test, expect, type Browser, type BrowserContext, type Page } from "@playwright/test";
import { networkInterfaces } from "node:os";
import { startServer, type Auth, type RunningServer } from "./server";

/**
 * #90: behind HTTP Basic auth the Studio showed no databases when it was
 * opened anywhere but the server root. The browser logs in with its own Basic
 * prompt and sends the credentials only below the path it was asked on, so a
 * login at /studio/ never reached /db. These tests open the Studio every way
 * a user does, on every authentication mode, and check that it loads its
 * data, or says why it cannot, but never shows an empty Studio.
 *
 * Selectors are roles, accessible names and the exact texts shared with
 * @grafeo-db/ui, so the suite carries over to the rebuilt Studio.
 */

const USER = "admin";
const PASSWORD = "secret";
const TOKEN = "e2e-token";

const NOT_SIGNED_IN = "Not signed in. The server refused this request; sign in to load it.";
const NO_ACCESS = "No access. The server refused this request for this account.";

let server: RunningServer | undefined;

test.afterEach(async () => {
  await server?.stop();
  server = undefined;
});

async function start(auth: Auth): Promise<string> {
  server = await startServer(auth);
  return server.base;
}

/** This machine's first non-loopback IPv4 address, if it has one. */
function lanAddress(): string | undefined {
  for (const addresses of Object.values(networkInterfaces())) {
    for (const a of addresses ?? []) if (a.family === "IPv4" && !a.internal) return a.address;
  }
  return undefined;
}

/** A browser session that answers the login prompt with these credentials. */
async function signedIn(browser: Browser, password = PASSWORD): Promise<BrowserContext> {
  return browser.newContext({ httpCredentials: { username: USER, password } });
}

/**
 * A Chromium page whose session answers the login prompt itself and counts the prompts. Playwright's
 * `httpCredentials` answer every challenge, so they can't tell a prompt from the silent retry with a login the browser
 * already holds. Chromium asks DevTools (`Fetch.authRequired`) only when it holds no login for the challenge's realm,
 * which is when a user would see the prompt.
 */
async function promptCounting(browser: Browser) {
  const context = await browser.newContext();
  const page = await context.newPage();
  const cdp = await context.newCDPSession(page);
  let prompts = 0;
  cdp.on("Fetch.requestPaused", ({ requestId }) => {
    void cdp.send("Fetch.continueRequest", { requestId }).catch(() => {});
  });
  cdp.on("Fetch.authRequired", ({ requestId }) => {
    prompts++;
    void cdp
      .send("Fetch.continueWithAuth", {
        requestId,
        authChallengeResponse: { response: "ProvideCredentials", username: USER, password: PASSWORD },
      })
      .catch(() => {});
  });
  await cdp.send("Fetch.enable", { handleAuthRequests: true });
  return { context, page, prompts: () => prompts };
}

/** Every API response the page gets, as "METHOD /path STATUS". */
function recordApi(page: Page): string[] {
  const seen: string[] = [];
  page.on("response", (res) => {
    const url = new URL(res.url());
    if (url.pathname.startsWith("/studio") || url.pathname === "/") return;
    seen.push(`${res.request().method()} ${url.pathname} ${res.status()}`);
  });
  return seen;
}

/**
 * The Studio loaded its data: connected, the default database in the
 * sidebar's Databases list (on every page), no refusal.
 */
async function expectStudioLoaded(page: Page) {
  await expect(page.getByText("Connected", { exact: true })).toBeVisible();
  await expect(
    page.getByRole("list", { name: "Databases" }).getByRole("button", { name: "default", exact: true }),
  ).toBeVisible();
  await expect(page.getByText(NOT_SIGNED_IN)).toHaveCount(0);
  await expect(page.getByText(NO_ACCESS)).toHaveCount(0);
}

test.describe("Studio behind Basic auth (#90)", () => {
  for (const entry of ["/", "/studio/", "/studio/databases", "/studio/databases/default"]) {
    test(`loads its data when opened at ${entry}`, async ({ browser }) => {
      const base = await start({ kind: "basic", user: USER, password: PASSWORD });
      const context = await signedIn(browser);
      const page = await context.newPage();
      const api = recordApi(page);
      await page.goto(base + entry);
      await expectStudioLoaded(page);
      // The list entry above proves the database list was answered: a refused list
      // shows the refused note instead. (Firefox reports the challenge's 401 to
      // the page but not the silent retry, so response events cannot show it.)
      expect(api.some((r) => r.startsWith("GET /db "))).toBe(true);
      expect(api.filter((r) => r.endsWith(" 403"))).toEqual([]);
      await context.close();
    });
  }

  test("asks for the login once, opened at a deep link", async ({ browser, browserName }) => {
    test.skip(browserName !== "chromium", "only Chromium tells DevTools when it would show the login prompt");
    const base = await start({ kind: "basic", user: USER, password: PASSWORD });
    const { context, page, prompts } = await promptCounting(browser);
    await page.goto(`${base}/studio/databases/default`);
    await expectStudioLoaded(page);
    expect(prompts()).toBe(1);
    // The API calls outside /studio/ and every way back in reuse that login.
    await page.reload();
    await expectStudioLoaded(page);
    await page.goto(`${base}/`);
    await expectStudioLoaded(page);
    await page.goto(`${base}/studio/tokens`);
    await expectStudioLoaded(page);
    expect(prompts()).toBe(1);
    await context.close();
  });

  test("keeps its data after a reload", async ({ browser }) => {
    const base = await start({ kind: "basic", user: USER, password: PASSWORD });
    const context = await signedIn(browser);
    const page = await context.newPage();
    await page.goto(`${base}/studio/`);
    await expectStudioLoaded(page);
    await page.reload();
    await expectStudioLoaded(page);
    await context.close();
  });

  test("loads in a new browser session opened at a bookmark", async ({ browser }) => {
    const base = await start({ kind: "basic", user: USER, password: PASSWORD });
    for (let session = 0; session < 2; session++) {
      const context = await signedIn(browser);
      const page = await context.newPage();
      await page.goto(`${base}/studio/databases`);
      await expectStudioLoaded(page);
      await context.close();
    }
  });

  test("loads at the root after a session that started at /studio/", async ({ browser }) => {
    const base = await start({ kind: "basic", user: USER, password: PASSWORD });
    const context = await signedIn(browser);
    const page = await context.newPage();
    await page.goto(`${base}/studio/`);
    await expectStudioLoaded(page);
    await page.goto(`${base}/`);
    await expectStudioLoaded(page);
    await context.close();
  });

  test("loads on a plain-HTTP address that is not localhost", async ({ browser }) => {
    // Browsers send fetch metadata (Sec-Fetch-Site) only to HTTPS or localhost. Reached by a LAN address over plain
    // HTTP, the Studio's own marker header is what earns the Basic challenge, and the page runs outside a secure
    // context (no crypto.randomUUID).
    const lan = lanAddress();
    test.skip(!lan, "no non-loopback IPv4 address on this machine");
    server = await startServer({ kind: "basic", user: USER, password: PASSWORD }, [], lan!);
    const context = await signedIn(browser);
    const page = await context.newPage();
    await page.goto(`${server.base}/studio/`);
    expect(await page.evaluate(() => window.isSecureContext)).toBe(false);
    await expectStudioLoaded(page);
    // And it writes there: an IP address in Host is never a DNS-rebinding name.
    const status = await page.evaluate(async () => {
      const res = await fetch("/query", {
        method: "POST",
        headers: { "Content-Type": "application/json", "X-Grafeo-Studio": "1" },
        body: JSON.stringify({ query: "INSERT (:Probe {at: 'lan'})" }),
      });
      return res.status;
    });
    expect(status).toBe(200);
    await context.close();
  });

  test("refuses wrong credentials", async ({ browser }) => {
    const base = await start({ kind: "basic", user: USER, password: PASSWORD });
    const context = await signedIn(browser, "wrong");
    const page = await context.newPage();
    const response = await page.goto(`${base}/studio/`);
    expect(response?.status()).toBe(401);
    await context.close();
  });

  test("refuses a cancelled login", async ({ browser }) => {
    const base = await start({ kind: "basic", user: USER, password: PASSWORD });
    const context = await browser.newContext();
    const page = await context.newPage();
    const response = await page.goto(`${base}/studio/`);
    expect(response?.status()).toBe(401);
    await context.close();
  });

  test("loads on a server with Basic auth and a token", async ({ browser }) => {
    const base = await start({ kind: "basic+token", user: USER, password: PASSWORD, token: TOKEN });
    const context = await signedIn(browser);
    const page = await context.newPage();
    await page.goto(`${base}/studio/`);
    await expectStudioLoaded(page);
    // The browser's login is the sign-in here: no token is asked for.
    await expect(page.getByLabel("API token")).toHaveCount(0);
    await context.close();
  });
});

test.describe("Studio on other authentication modes", () => {
  test("loads without authentication", async ({ page }) => {
    const base = await start({ kind: "none" });
    const response = await page.goto(`${base}/studio/`);
    // No other site may frame the Studio (it would run with the browser's login under another page).
    expect(response?.headers()["x-frame-options"]).toBe("DENY");
    expect(response?.headers()["content-security-policy"]).toBe("frame-ancestors 'none'");
    await expectStudioLoaded(page);
  });
});

/**
 * A token-only server: a browser can't send a bearer token with a page load, so the Studio's files load without one
 * and the Studio asks for the token before it calls the API. The token is kept for the browser tab's session only.
 */
test.describe("Studio on a token-only server", () => {
  const SIGN_IN = { name: "Sign in", level: 1 } as const;

  async function signIn(page: Page, token: string) {
    await page.getByLabel("API token").fill(token);
    await page.getByRole("button", { name: "Sign in", exact: true }).click();
  }

  test("asks for the token, then loads with it", async ({ page }) => {
    const base = await start({ kind: "token", token: TOKEN });
    const response = await page.goto(`${base}/studio/`);
    expect(response?.status()).toBe(200);
    // No Basic prompt: a user name and password could never get through.
    expect(response?.headers()["www-authenticate"]).toBeUndefined();
    await expect(page.getByRole("heading", SIGN_IN)).toBeVisible();
    await expect(page.getByLabel("API token")).toHaveAttribute("type", "password");
    await signIn(page, TOKEN);
    await expectStudioLoaded(page);
    await expect(page.getByRole("heading", SIGN_IN)).toHaveCount(0);
    // In the tab's session storage only: never in localStorage or the address.
    const stored = await page.evaluate(() => ({ local: JSON.stringify(localStorage), session: JSON.stringify(sessionStorage) }));
    expect(stored.local).not.toContain(TOKEN);
    expect(stored.session).toContain(TOKEN);
    expect(page.url()).not.toContain(TOKEN);
  });

  test("a wrong token is not accepted", async ({ page }) => {
    const base = await start({ kind: "token", token: TOKEN });
    await page.goto(`${base}/studio/`);
    await signIn(page, "wrong-token");
    await expect(page.getByLabel("API token")).toHaveAccessibleDescription(/The server did not accept this token\./);
    await expect(page.getByRole("heading", SIGN_IN)).toBeVisible();
    expect(await page.evaluate(() => JSON.stringify(sessionStorage))).not.toContain("wrong-token");
  });

  test("a reload keeps the session, at the page it was opened on", async ({ page }) => {
    const base = await start({ kind: "token", token: TOKEN });
    await page.goto(`${base}/studio/databases/default`);
    await signIn(page, TOKEN);
    await expectStudioLoaded(page);
    await expect(page.getByRole("heading", { name: /default/, level: 1 })).toBeVisible();
    await page.reload();
    await expectStudioLoaded(page);
    await expect(page.getByRole("heading", { name: /default/, level: 1 })).toBeVisible();
    await expect(page.getByRole("heading", SIGN_IN)).toHaveCount(0);
  });

  test("sign out asks for the token again", async ({ page }) => {
    const base = await start({ kind: "token", token: TOKEN });
    await page.goto(`${base}/studio/`);
    await signIn(page, TOKEN);
    await expectStudioLoaded(page);
    await page.getByRole("button", { name: "Sign out" }).click();
    await expect(page.getByRole("heading", SIGN_IN)).toBeVisible();
    expect(await page.evaluate(() => JSON.stringify(sessionStorage))).not.toContain(TOKEN);
    await page.reload();
    await expect(page.getByRole("heading", SIGN_IN)).toBeVisible();
  });
});

/** Answers the page's requests to `url` (only those with `method`, when given) with a refusal of `status`. */
function refuse(page: Page, url: string, status: 401 | 403, method?: string) {
  return page.route(url, (route) =>
    method && route.request().method() !== method
      ? route.fallback()
      : route.fulfill({
          status,
          contentType: "application/json",
          body: JSON.stringify({ error: status === 401 ? "unauthorized" : "forbidden", detail: null }),
        }),
  );
}

test.describe("a refused request is said, never shown as empty", () => {
  for (const [status, text] of [
    [401, NOT_SIGNED_IN],
    [403, NO_ACCESS],
  ] as const) {
    test(`a ${status} on the database list`, async ({ page }) => {
      const base = await start({ kind: "none" });
      await refuse(page, "**/db", status);

      // The workbench sidebar.
      await page.goto(`${base}/studio/`);
      await expect(page.getByRole("status").filter({ hasText: text })).toBeVisible();
      await expect(page.getByText("No databases")).toHaveCount(0);

      // The databases page: its stats and its cards.
      await page.goto(`${base}/studio/databases`);
      await expect(page.getByRole("status").filter({ hasText: text })).not.toHaveCount(0);
      await expect(page.getByText("No databases yet.")).toHaveCount(0);
      // The stats keep the public server facts but show no database totals.
      await expect(page.getByText("Uptime", { exact: true })).toBeVisible();
      await expect(page.getByText("Nodes", { exact: true })).toHaveCount(0);
      // New database is refused too, and keeps its reason within reach of the keyboard.
      const create = page.getByRole("button", { name: "New database" });
      await expect(create).toBeDisabled();
      await create.focus();
      await expect(create).toBeFocused();
      await expect(create).toHaveAccessibleDescription(
        "The server refused the database list, so a new database can't be made from here.",
      );
    });

    test(`a ${status} on the schema`, async ({ page }) => {
      const base = await start({ kind: "none" });
      await refuse(page, "**/db/default/schema", status);
      await page.goto(`${base}/studio/`);
      await expect(page.getByRole("status").filter({ hasText: text })).toBeVisible();
      await expect(page.getByText("No labels yet.")).toHaveCount(0);
    });

    test(`a ${status} on a query`, async ({ page }) => {
      const base = await start({ kind: "none" });
      await refuse(page, "**/query", status, "POST");
      await page.goto(`${base}/studio/`);
      const editor = page.getByRole("textbox", { name: "Query editor" });
      await editor.click();
      await page.keyboard.press("ControlOrMeta+a");
      await page.keyboard.press("Delete");
      await editor.pressSequentially("RETURN 1 AS one");
      await page.getByRole("button", { name: "Run", exact: true }).click();
      await expect(page.getByRole("status").filter({ hasText: text }).first()).toBeVisible();
      await expect(page.getByRole("table", { name: "Results" })).toHaveCount(0);
      // The status bar says it too, in short.
      await expect(page.getByText(text.split(".")[0], { exact: true })).toBeVisible();
    });

    test(`a ${status} on a database's counts`, async ({ page }) => {
      const base = await start({ kind: "none" });
      await refuse(page, "**/db/default/stats", status);
      await page.goto(`${base}/studio/databases/default`);
      await expect(page.getByRole("status").filter({ hasText: text })).toBeVisible();
      await expect(page.getByText("Nodes", { exact: true })).toHaveCount(0);
    });

    test(`a ${status} on the API tokens`, async ({ page }) => {
      const base = await start({ kind: "none" });
      // The Studio asks for the list only where /health says the server keeps tokens
      await page.route("**/health", async (route) => {
        const response = await route.fetch();
        await route.fulfill({ response, json: { ...(await response.json()), auth: { credentials: true, token_store: true } } });
      });
      await refuse(page, "**/admin/tokens", status);
      await page.goto(`${base}/studio/tokens`);
      await expect(page.getByRole("status").filter({ hasText: text })).toBeVisible();
      await expect(page.getByText("No tokens yet.", { exact: false })).toHaveCount(0);
      await expect(page.getByRole("button", { name: "New token" })).toBeDisabled();
    });
  }
});

/**
 * The Studio opened by a host name over plain HTTP, as on a LAN or behind a service name. The browser sends no fetch
 * metadata there. A Basic server offers its login and takes the Studio's writes only on a trusted name (loopback,
 * `--host`, an IP address, `--trusted-hosts`); under any other name a DNS-rebinding page would get the server's login
 * prompt for its own name. Chromium maps the made-up names to loopback (a browser of its own, launched with the
 * mapping); the other browsers can't, so they skip.
 */
test.describe("Studio opened by a host name", () => {
  test.skip(({ browserName }) => browserName !== "chromium", "only Chromium maps a host name to an address");

  let named: Browser | undefined;
  test.beforeEach(async ({ playwright }) => {
    named = await playwright.chromium.launch({
      args: ["--host-resolver-rules=MAP grafeo.test 127.0.0.1, MAP rebound.test 127.0.0.1"],
    });
  });
  test.afterEach(async () => {
    await named?.close();
    named = undefined;
  });

  test("a trusted name offers the login and the Studio writes there", async () => {
    const browser = named!;
    server = await startServer({ kind: "basic", user: USER, password: PASSWORD }, ["--trusted-hosts", "grafeo.test"]);
    const port = new URL(server.base).port;
    const context = await signedIn(browser);
    const page = await context.newPage();
    await page.goto(`http://grafeo.test:${port}/studio/`);
    await expectStudioLoaded(page);
    const status = await page.evaluate(async () => {
      const res = await fetch("/query", {
        method: "POST",
        headers: { "Content-Type": "application/json", "X-Grafeo-Studio": "1" },
        body: JSON.stringify({ query: "INSERT (:Probe {at: 'name'})" }),
      });
      return res.status;
    });
    expect(status).toBe(200);
    await context.close();
  });

  test("an untrusted name offers no login and says how to add it", async () => {
    const browser = named!;
    server = await startServer({ kind: "basic", user: USER, password: PASSWORD }, ["--trusted-hosts", "grafeo.test"]);
    const port = new URL(server.base).port;
    // The context would answer a login prompt; none comes, so it never sends the password to this name.
    const context = await signedIn(browser);
    const page = await context.newPage();
    const response = await page.goto(`http://rebound.test:${port}/studio/`);
    expect(response?.status()).toBe(401);
    expect(response?.headers()["www-authenticate"]).toBeUndefined();
    await expect(page.getByText("--trusted-hosts", { exact: false })).toBeVisible();
    await context.close();
  });
});
