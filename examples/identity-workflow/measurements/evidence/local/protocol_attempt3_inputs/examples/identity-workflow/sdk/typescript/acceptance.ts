import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { Configuration, DefaultApi, ResponseError } from "../../../../target/identity-reference/sdk/typescript/src/index";

interface Context {
  base_url: string;
  root_ca_pem_file: string;
  cookie_name: string;
  cookie_value: string;
  csrf_token: string;
  expected_user_id: string;
}

async function rejection(call: Promise<unknown>, status: number): Promise<void> {
  try { await call; assert.fail("Expected a rejected SDK request"); }
  catch (error) {
    assert.ok(error instanceof ResponseError);
    assert.equal(error.response.status, status);
    const problem = await error.response.json();
    assert.equal(problem.status, status);
  }
}

async function main(): Promise<void> {
  const path = process.env.E1_SDK_CONTEXT_FILE;
  assert.ok(path);
  const raw = readFileSync(path);
  assert.ok(raw.length <= 16384);
  const context: Context = JSON.parse(raw.toString("utf8"));
  const origin = new URL(context.base_url);
  assert.equal(origin.protocol, "https:");
  assert.equal(origin.hostname, "localhost");
  assert.equal(context.cookie_name, "__Host-apikit-session");
  assert.equal(process.env.NODE_EXTRA_CA_CERTS, context.root_ca_pem_file);
  function client(authenticated: boolean): DefaultApi {
    const headers: Record<string, string> = { Origin: origin.origin };
    if (authenticated) headers.Cookie = `${context.cookie_name}=${context.cookie_value}`;
    return new DefaultApi(new Configuration({
      basePath: context.base_url,
      headers,
      fetchApi: (input, init) => fetch(input, { ...init, redirect: "manual", signal: AbortSignal.timeout(5000) }),
    }));
  }
  const api = client(true);
  assert.equal((await api.me()).id, context.expected_user_id);
  await rejection(client(false).me(), 401);
  const original = await api.preferences();
  const preferences = { theme: "light", locale: "en", emailNotifications: false };
  const xCsrfToken = context.csrf_token;
  assert.deepEqual(await api.replacePreferences({ xCsrfToken, preferences }), preferences);
  assert.deepEqual(await api.preferences(), preferences);
  await rejection(api.replacePreferences({ xCsrfToken: "invalid-token", preferences }), 403);
  assert.equal((await api.updateProfile({ xCsrfToken, patchProfile: { displayName: "SDK TypeScript Profile" } })).displayName, "SDK TypeScript Profile");
  assert.ok((await api.permissions()).includes("directory:read"));
  assert.ok((await api.users({ limit: 20, offset: 0 })).items.length > 0);
  assert.equal((await api.user({ userId: context.expected_user_id })).id, context.expected_user_id);
  assert.ok((await api.sessions()).some(session => session.current));
  await api.refresh({ xCsrfToken });
  assert.equal((await api.me()).id, context.expected_user_id);
  await api.replacePreferences({ xCsrfToken, preferences: original });
  // The unchanged typescript-fetch runtime exposes non-2xx responses as
  // ResponseError. Browser navigation is explicit; this test preserves303.
  try { await api.loginRaw(); assert.fail("Expected the declared redirect response"); }
  catch (error) {
    assert.ok(error instanceof ResponseError);
    assert.equal(error.response.status, 303);
    const location = new URL(error.response.headers.get("location")!);
    assert.equal(location.protocol, "https:");
    assert.equal(location.hostname, "localhost");
    assert.equal(await error.response.text(), "");
  }
  console.log(JSON.stringify({ status: "passed", operations: ["GET /auth/login", "GET /me", "PATCH /me", "GET /me/preferences", "PUT /me/preferences", "GET /me/permissions", "GET /me/sessions", "GET /users", "GET /users/{user_id}", "POST /auth/refresh"] }));
}

main().catch(() => { console.error("Generated TypeScript SDK acceptance failed"); process.exitCode = 1; });
