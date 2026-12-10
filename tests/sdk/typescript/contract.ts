import assert from "node:assert/strict";
import { Configuration, DefaultApi, ResponseError } from "../../../target/contract-sdk/typescript/src/index";

const basePath = process.env.APIKIT_SDK_BASE_URL;
assert.equal(process.env.APIKIT_SDK_ALLOW_WRITE, "1");
assert.ok(basePath?.startsWith("http://127.0.0.1:"));
const client = new DefaultApi(new Configuration({
  basePath,
  fetchApi: (input, init) => fetch(input, { ...init, signal: AbortSignal.timeout(5000) }),
}));

async function problem(call: Promise<unknown>, status: number, code?: string) {
  try {
    await call;
    assert.fail(`expected HTTP ${status}`);
  } catch (error) {
    assert.ok(error instanceof ResponseError);
    assert.equal(error.response.status, status);
    assert.match(error.response.headers.get("content-type") ?? "", /^application\/problem\+json/);
    const body = await error.response.json();
    assert.equal(body.status, status);
    if (code) assert.equal(body.code, code);
    assert.equal(typeof body.request_id, "string");
  }
}

async function main() {
  const first = await client.getProduct({ id: 1 });
  assert.equal(first.id, 1);
  assert.equal(first.name, "Demo product");
  const all = await client.listProducts();
  assert.ok(all.some(product => product.id === 1));
  const echoed = await client.contractEcho({ xClientLabel: "typescript_sdk", cursor: "abc_123", sort: "desc", xViewMode: "full" });
  assert.equal(echoed.label, "typescript_sdk");
  assert.equal(echoed.cursorPresent, true);
  assert.equal(echoed.sort, "desc");
  assert.equal(echoed.mode, "full");
  const omitted = await client.contractEcho({ xClientLabel: "typescript_sdk" });
  assert.equal(omitted.cursorPresent, false);
  assert.equal(omitted.sort, "asc");
  assert.equal(omitted.mode, "compact");
  await problem(client.contractEcho({ xClientLabel: "invalid label" }), 400, "invalid_request_header");
  await problem(client.contractEcho({ xClientLabel: "typescript_sdk", xViewMode: "invalid" as never }), 400, "invalid_request_header");
  // The named model is generated from NewProduct's schema title. This compile
  // assertion and the actual POST catch mismatched request-body naming/shapes.
  const created = await client.createProduct({ newProduct: { id: 3, name: "TypeScript SDK item" } });
  assert.equal(created.id, 3);
  assert.equal(created.name, "TypeScript SDK item");
  assert.equal((await client.getProduct({ id: 3 })).name, created.name);
  const large = await client.createProduct({ newProduct: { id: 4_294_967_297, name: "Wide TypeScript ID" } });
  assert.equal(large.id, 4_294_967_297);
  assert.equal((await client.getProduct({ id: 4_294_967_297 })).id, large.id);
  await problem(client.getProduct({ id: 9999 }), 404, "product_not_found");
  await problem(client.createProduct({ newProduct: { id: 1, name: "Duplicate" } }), 409, "duplicate_product");
  await problem(client.createProduct({ newProduct: { id: 9, name: "" } }), 422);
  console.log("generated TypeScript client: GET/list/create/read-back/404/409/422 passed");
}

main().catch(error => { console.error(error); process.exitCode = 1; });
