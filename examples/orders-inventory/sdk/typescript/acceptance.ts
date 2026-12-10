import assert from "node:assert/strict";
import { Configuration, DefaultApi, ResponseError } from "../../../../target/orders-reference/sdk/typescript/src/index";

const product = "00000000-0000-4000-8000-000000000001";
const basePath = process.env.ORDER_SDK_BASE_URL;
assert.equal(process.env.ORDER_SDK_ALLOW_WRITE, "1");
assert.ok(basePath?.startsWith("http://127.0.0.1:"));

function client(key: string): DefaultApi {
  const credential = process.env[key];
  assert.ok(credential);
  return new DefaultApi(new Configuration({
    basePath,
    // The current registry cannot declare Idempotency-Key parameters. Explicit
    // consumer integration keeps the generated source/spec unchanged.
    headers: { "x-api-key": credential, "idempotency-key": "typescript-sdk-order" },
    fetchApi: (input, init) => fetch(input, { ...init, redirect: "error", signal: AbortSignal.timeout(5000) }),
  }));
}

async function rejection(call: Promise<unknown>, status: number): Promise<void> {
  try {
    await call;
    assert.fail(`expected HTTP ${status}`);
  } catch (error) {
    assert.ok(error instanceof ResponseError);
    assert.equal(error.response.status, status);
    const problem = await error.response.json();
    assert.equal(problem.status, status);
    assert.equal(typeof problem.request_id, "string");
  }
}

async function main(): Promise<void> {
  const admin = client("ORDER_TENANT_A_ADMIN_KEY");
  const before = await admin.getProduct({ id: product });
  const input = { createOrder: { items: [{ productId: product, quantity: 2 }] } };
  const created = await admin.createOrder(input);
  assert.equal(created.totalMinor, 200);
  assert.equal(created.status, "confirmed");
  assert.equal((await admin.getOrder({ id: created.id })).id, created.id);
  assert.equal((await admin.createOrder(input)).id, created.id);
  assert.equal((await admin.getProduct({ id: product })).available, before.available - 2);
  await rejection(client("ORDER_TENANT_B_ADMIN_KEY").getOrder({ id: created.id }), 404);
  await rejection(client("ORDER_TENANT_A_READER_KEY").createOrder(input), 403);
  console.log("generated TypeScript SDK: typed create/read/replay/tenant/role acceptance passed");
}

main().catch(() => { console.error("generated TypeScript SDK acceptance failed"); process.exitCode = 1; });
