import assert from "node:assert/strict";
import { createHash, generateKeyPairSync, randomUUID, sign } from "node:crypto";
import { createServer } from "node:http";
import { once } from "node:events";
import { setTimeout as delay } from "node:timers/promises";

const clientId = "knock-expiration-test";
const formPath = "/session-expiration-form";

async function startIdentityProvider() {
  const codes = new Map();
  const { privateKey, publicKey } = generateKeyPairSync("rsa", {
    modulusLength: 2048,
  });
  const jwk = {
    ...publicKey.export({ format: "jwk" }),
    kid: "fixture",
    alg: "RS256",
    use: "sig",
  };
  const encode = (value) =>
    Buffer.from(JSON.stringify(value)).toString("base64url");
  let origin;
  const server = createServer(async (request, response) => {
    try {
      const url = new URL(request.url, origin);
      if (url.pathname === "/authorize") {
        assert.equal(url.searchParams.get("client_id"), clientId);
        assert.equal(url.searchParams.get("code_challenge_method"), "S256");
        const callback = new URL(url.searchParams.get("redirect_uri"));
        const code = randomUUID();
        codes.set(code, {
          nonce: url.searchParams.get("nonce"),
          challenge: url.searchParams.get("code_challenge"),
          redirectUri: callback.href,
        });
        callback.searchParams.set("code", code);
        callback.searchParams.set("state", url.searchParams.get("state"));
        response.writeHead(302, { location: callback.href }).end();
        return;
      }
      if (url.pathname === "/jwks") {
        response
          .writeHead(200, { "content-type": "application/json" })
          .end(JSON.stringify({ keys: [jwk] }));
        return;
      }
      assert.equal(url.pathname, "/token");
      const chunks = [];
      for await (const chunk of request) chunks.push(chunk);
      const parameters = new URLSearchParams(Buffer.concat(chunks).toString());
      const code = parameters.get("code");
      const grant = codes.get(code);
      assert.ok(grant, "authorization code must be live and single-use");
      codes.delete(code);
      assert.equal(parameters.get("redirect_uri"), grant.redirectUri);
      assert.equal(
        createHash("sha256")
          .update(parameters.get("code_verifier"))
          .digest("base64url"),
        grant.challenge,
      );
      const now = Math.floor(Date.now() / 1000);
      const claims = encode({
        iss: origin,
        sub: "oidc-fixture-user",
        aud: clientId,
        iat: now,
        exp: now + 180,
        nonce: grant.nonce,
      });
      const input = `${encode({ alg: "RS256", kid: jwk.kid, typ: "JWT" })}.${claims}`;
      const signature = sign(
        "RSA-SHA256",
        Buffer.from(input),
        privateKey,
      ).toString("base64url");
      response.writeHead(200, { "content-type": "application/json" }).end(
        JSON.stringify({
          access_token: "fixture-access-token",
          token_type: "Bearer",
          id_token: `${input}.${signature}`,
        }),
      );
    } catch (error) {
      response.writeHead(400, { "content-type": "application/json" }).end(
        JSON.stringify({
          error: "invalid_request",
          error_description: error.message,
        }),
      );
    }
  });
  server.listen(0, "127.0.0.1");
  await once(server, "listening");
  // The OIDC provider configuration allows HTTP only for localhost fixtures.
  origin = `http://localhost:${server.address().port}`;
  return {
    origin,
    close: () =>
      new Promise((resolve) => {
        server.closeAllConnections();
        server.close(resolve);
      }),
  };
}

export function sessionExpirationForm(request, response, submissions) {
  if (request.url !== formPath) return false;
  if (request.method === "POST") {
    const chunks = [];
    request.on("data", (chunk) => chunks.push(chunk));
    request.on("end", () => {
      const fields = new URLSearchParams(Buffer.concat(chunks).toString());
      submissions.push({ id: fields.get("id"), draft: fields.get("draft") });
      response
        .writeHead(200, { "content-type": "text/plain" })
        .end(`saved:${fields.get("id")}`);
    });
  } else {
    response
      .writeHead(200, { "content-type": "text/html; charset=utf-8" })
      .end(
        '<!doctype html><form method="post"><label>Submission ID <input name="id"></label><label>Draft <textarea name="draft"></textarea></label><button>Save draft</button></form>',
      );
  }
  return true;
}

export async function verifyOidcSessionExpiration({
  api,
  newContext,
  adminOrigin,
  authOrigin,
  serviceOrigin,
  totpId,
  cookieName,
  submissions,
}) {
  const issuer = await startIdentityProvider();
  const contexts = [];
  const target = serviceOrigin + formPath;
  const bindingEndpoint = "/api/admin/auth/oidc";
  const getSession = (id) => api(`/api/admin/sessions/${id}`, undefined, "GET");
  const configure = (mode, ipGrant) =>
    api("/api/admin/config/auth_credential_settings", {
      session_expiration_mode: mode,
      session_ttl_seconds: 60,
      session_idle_ttl_seconds: 60,
      session_max_ttl_seconds: 90,
      post_login_ip_grant_mode: ipGrant,
    });

  try {
    const adminContext = await newContext();
    contexts.push(adminContext);
    const adminPage = await adminContext.newPage();
    await adminPage.setViewportSize({ width: 375, height: 812 });
    await adminPage.goto(`${adminOrigin}/#/system?tab=session`);
    const entry = adminPage.getByRole("link", {
      name: /会话续期策略|Session expiry policy/,
    });
    await entry.getByText(/滑动续期|Sliding expiration/).waitFor();
    assert.equal(
      await adminPage
        .getByRole("spinbutton", { name: /空闲有效期|Idle timeout/ })
        .count(),
      0,
    );
    await entry.focus();
    await adminPage.keyboard.press("Enter");
    await adminPage.waitForURL("**/#/system/session-expiration");
    const policy = adminPage.getByRole("group", {
      name: /续期方式|Renewal mode/,
    });
    const sliding = policy.getByRole("button", {
      name: /滑动续期|Sliding expiration/,
    });
    const fixed = policy.getByRole("button", {
      name: /固定有效期|Fixed expiration/,
    });
    await sliding.waitFor();
    assert.equal(await sliding.getAttribute("aria-pressed"), "true");
    const idle = adminPage.getByRole("spinbutton", {
      name: /空闲有效期|Idle timeout/,
    });
    assert.equal(await idle.count(), 2);
    await fixed.click();
    assert.equal(await idle.count(), 0);
    await adminPage
      .getByRole("button", { name: /放弃|Discard/ })
      .first()
      .click();
    assert.equal(await sliding.getAttribute("aria-pressed"), "true");
    const save = async () => {
      const [response] = await Promise.all([
        adminPage.waitForResponse(
          (reply) =>
            new URL(reply.url()).pathname ===
              "/api/admin/config/auth_credential_settings" &&
            reply.request().method() === "POST",
        ),
        adminPage
          .getByRole("button", { name: /保存更改|Save changes/ })
          .first()
          .click(),
      ]);
      assert.equal(response.status(), 200);
      return response.request().postDataJSON();
    };
    await fixed.click();
    assert.deepEqual(Object.keys(await save()).sort(), [
      "remember_me_ttl_seconds",
      "session_expiration_mode",
      "session_ttl_seconds",
    ]);
    await adminPage.reload();
    await fixed.waitFor();
    assert.equal(await fixed.getAttribute("aria-pressed"), "true");
    await adminPage
      .getByLabel("breadcrumb")
      .locator('a[href="#/system?tab=session"]')
      .click();
    await entry.getByText(/固定有效期|Fixed expiration/).waitFor();

    await adminPage
      .getByRole("button", {
        name: /不自动授权 IP|Do not authorize IP automatically/,
      })
      .click();
    assert.deepEqual(Object.keys(await save()).sort(), [
      "post_login_ip_grant_mode",
      "post_login_ip_grant_ttl_seconds",
      "session_ip_mobility_enabled",
      "session_ip_mobility_window_seconds",
    ]);
    await entry.getByText(/固定有效期|Fixed expiration/).waitFor();
    console.log(
      "PASS session expiry subpage navigates, saves, reloads, and keeps IP access settings separate",
    );

    const provider = await api(`${bindingEndpoint}/providers`, {
      type: "custom_oidc",
      name: "Session expiry fixture",
      connection_config: {
        client_id: clientId,
        client_secret: "local-test-secret",
        issuer: issuer.origin,
        authorization_endpoint: issuer.origin + "/authorize",
        token_endpoint: issuer.origin + "/token",
        jwks_uri: issuer.origin + "/jwks",
      },
    });
    const invite = await api(`${bindingEndpoint}/invitations`, {
      totp_id: totpId,
      provider_id: provider.id,
    });
    const bindContext = await newContext();
    contexts.push(bindContext);
    const bindPage = await bindContext.newPage();
    const bound = await bindPage.goto(invite.invite_url);
    assert.equal(
      bound.status(),
      200,
      await bindPage.locator("body").innerText(),
    );
    const bindings = await api(
      `${bindingEndpoint}/totp/${totpId}/bindings`,
      undefined,
      "GET",
    );
    assert.ok(
      JSON.stringify(bindings).includes(provider.id),
      "the OIDC callback completes the invitation binding",
    );

    const cases = [
      {
        name: "sliding",
        mode: "sliding",
        visit: true,
        expected: true,
        grant: "disabled",
      },
      {
        name: "fixed",
        mode: "fixed",
        visit: true,
        expected: false,
        grant: "disabled",
      },
      {
        name: "idle",
        mode: "sliding",
        visit: false,
        expected: false,
        grant: "disabled",
      },
      {
        name: "following IP grant",
        mode: "sliding",
        visit: true,
        expected: true,
        grant: "follow_session",
      },
    ];
    const runs = [];
    for (const test of cases) {
      await configure(test.mode, test.grant);
      const context = await newContext(
        test.grant === "follow_session" ? "follow-ip" : "oidc",
      );
      contexts.push(context);
      const page = await context.newPage();
      const [unauthenticated] = await Promise.all([
        page.waitForResponse((response) => response.url() === target),
        page.goto(target),
      ]);
      assert.ok(unauthenticated.status() >= 300, "fixture must require login");
      await page.waitForURL(
        (url) => url.origin === authOrigin && url.pathname === "/login",
      );
      await page
        .getByRole("button", { name: /Session expiry fixture/ })
        .click();
      await page.waitForURL(target);
      const cookie = (await context.cookies(target)).find(
        ({ name }) => name === cookieName,
      );
      assert.ok(
        cookie?.secure && cookie.httpOnly,
        "OIDC issues a Secure, HttpOnly session cookie",
      );
      const original = await getSession(cookie.value);
      assert.equal(original.method, "OIDC");
      const issuedAt = Date.parse(original.loginTime);
      assert.equal(Date.parse(original.expiresAt) - issuedAt, 60_000);
      const at = (seconds) =>
        delay(Math.max(0, issuedAt + seconds * 1000 - Date.now()));
      if (test.grant === "follow_session") {
        assert.equal(original.postLoginIpGrantMode, "follow_session");
      }
      if (test.name === "sliding") {
        await adminPage.setViewportSize({ width: 1280, height: 800 });
        await adminPage.goto(`${adminOrigin}/#/sessions?tab=sessions`);
        const row = adminPage
          .getByRole("row")
          .filter({ hasText: cookie.value.slice(0, 8) });
        await row.getByText(/滑动续期|Sliding expiration/).waitFor();
        await row.getByRole("button", { name: /详情|Details/ }).click();
        await adminPage
          .getByRole("dialog")
          .getByText(/最晚到期时间|Latest expiry/)
          .waitFor();
        console.log(
          "PASS session management displays the live policy and its hard deadline",
        );
      }
      const run = async () => {
        const id = randomUUID();
        const draft = "Draft entered before the original deadline";
        await page.getByRole("textbox", { name: "Submission ID" }).fill(id);
        await page.getByRole("textbox", { name: "Draft" }).fill(draft);
        if (test.name === "sliding") {
          await at(20);
          assert.equal(
            await page.evaluate(
              async () => (await fetch(location.href)).status,
            ),
            200,
          );
          const earlyRenewal = await getSession(cookie.value);
          assert.ok(
            Date.parse(earlyRenewal.expiresAt) > Date.parse(original.expiresAt),
          );

          const details = adminPage.getByRole("dialog");
          await adminPage.keyboard.press("Escape");
          await details.waitFor({ state: "hidden" });
          const row = adminPage
            .getByRole("row")
            .filter({ hasText: cookie.value.slice(0, 8) });
          const [detailResponse] = await Promise.all([
            adminPage.waitForResponse(
              (response) =>
                new URL(response.url()).pathname ===
                `/api/admin/sessions/${cookie.value}`,
            ),
            row.getByRole("button", { name: /详情|Details/ }).click(),
          ]);
          assert.equal(
            (await detailResponse.json()).data.expiresAt,
            earlyRenewal.expiresAt,
          );
        }
        if (test.visit) {
          await at(40);
          assert.equal(
            await page.evaluate(
              async () => (await fetch(location.href)).status,
            ),
            200,
          );
          const after = await getSession(cookie.value);
          assert.equal(
            Date.parse(after.expiresAt) - issuedAt,
            test.expected ? 90_000 : 60_000,
          );
          if (test.expected) {
            assert.equal(
              after.slidingExpiration.absoluteExpiresAt,
              original.slidingExpiration.absoluteExpiresAt,
            );
          }
          if (test.grant === "follow_session") {
            await at(45);
            const records = await api("/api/admin/whitelist", undefined, "GET");
            const grant = records.find(
              (record) => record.id === original.postLoginIpGrantRecordId,
            );
            assert.equal(
              grant?.expireAt,
              Math.floor(Date.parse(after.expiresAt) / 1000),
            );
          }
        }
        await at(70);
        const authRequests = [];
        page.on("request", (request) => {
          const url = new URL(request.url());
          if (url.origin === issuer.origin || url.pathname.includes("/login"))
            authRequests.push(url.href);
        });
        const [submitted] = await Promise.all([
          page.waitForResponse(
            (response) =>
              response.url() === target &&
              response.request().method() === "POST",
          ),
          page.getByRole("button", { name: "Save draft" }).click(),
        ]);
        if (test.expected) {
          assert.equal(submitted.status(), 200);
          assert.equal(await submitted.text(), `saved:${id}`);
          assert.deepEqual(
            authRequests,
            [],
            "post-expiry save must not restart authentication",
          );
          assert.deepEqual(
            submissions.filter((entry) => entry.id === id),
            [{ id, draft }],
          );
          await at(95);
          const hardExpired = await page.evaluate(
            async ({ id, draft }) => {
              const response = await fetch(location.href, {
                method: "POST",
                body: new URLSearchParams({ id, draft }),
                redirect: "manual",
              });
              return (
                response.type === "opaqueredirect" || response.status >= 400
              );
            },
            { id, draft },
          );
          assert.ok(hardExpired, "maximum lifetime must end the session");
          assert.equal(
            submissions.filter((entry) => entry.id === id).length,
            1,
          );
        } else {
          assert.ok(
            submitted.status() >= 300,
            `${test.name} must require reauthentication`,
          );
          assert.equal(
            submissions.filter((entry) => entry.id === id).length,
            0,
          );
        }
        console.log(`PASS OIDC session expiry: ${test.name}`);
      };
      // Attach the rejection handler immediately while setting up other cases.
      runs.push(
        run().then(
          () => null,
          (error) => error,
        ),
      );
    }
    const failures = (await Promise.all(runs)).filter(Boolean);
    assert.deepEqual(failures, []);
  } finally {
    await Promise.all(contexts.map((context) => context.close()));
    await issuer.close();
  }
}
