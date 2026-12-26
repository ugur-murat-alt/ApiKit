// Uses the generated client against a running server:
//   AUCTION_KEY=... node client/check.ts http://127.0.0.1:8080
import assert from "node:assert/strict";
import { OperationClient, OperationError, type Operations } from "./auction.ts";

const base = process.argv[2] ?? "http://127.0.0.1:8080";
// A browser would send its session cookie; here the key is a header.
const Socket = WebSocket as unknown as new (url: string, options: object) => WebSocket;
const socket = new Socket(`${base.replace("http", "ws")}/live`, {
  headers: { "x-api-key": process.env.AUCTION_KEY },
});
await new Promise((resolve, reject) => {
  socket.addEventListener("open", resolve);
  socket.addEventListener("error", reject);
});
const auction = new OperationClient(socket);

const [clock] = await auction.call("lots.list");
assert.ok(clock);
const price: number = clock.price;

// Two calls in flight: the second one ends the first.
const outbid = auction.call("lots.outbid", { lot: "clock", price });
const bid: Operations["lots.bid"]["output"] = await auction.call("lots.bid", {
  lot: "clock",
  amount: price + 1,
});
assert.equal(bid.leader, "example-bidder");
assert.equal((await outbid).price, price + 1);

const code = (work: Promise<unknown>) =>
  work.then(
    () => assert.fail("the call should fail"),
    (error: unknown) => {
      assert.ok(error instanceof OperationError);
      return error;
    },
  );

const low = await code(auction.call("lots.bid", { lot: "clock", amount: 1 }));
assert.deepEqual([low.status, low.code, low.data], [409, "bid_too_low", { price: price + 1 }]);

const stop = new AbortController();
const cancelled = code(auction.call("lots.outbid", { lot: "clock", price: price + 1 }, { signal: stop.signal }));
stop.abort();
assert.equal((await cancelled).code, "request_cancelled");

const lost = code(auction.call("lots.outbid", { lot: "clock", price: price + 1 }));
auction.close();
assert.equal((await lost).code, "connection_closed");
await auction.closed;
assert.equal((await code(auction.call("lots.list"))).code, "connection_closed");

// Wrong names and inputs do not compile.
// @ts-expect-error unknown operation
void (() => auction.call("lots.delete"));
// @ts-expect-error missing member
void (() => auction.call("lots.bid", { lot: "clock" }));
// @ts-expect-error this operation takes nothing
void (() => auction.call("lots.list", { lot: "clock" }));

console.log("client: ok");
