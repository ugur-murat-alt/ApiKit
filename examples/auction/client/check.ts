// Uses the generated client against a running server:
//   AUCTION_KEY=... node client/check.ts http://127.0.0.1:8080
import assert from "node:assert/strict";
import { OperationClient, OperationError, type Operations } from "./auction.ts";

const base = process.argv[2] ?? "http://127.0.0.1:8080";
// A browser would send its session cookie; here the key is a header.
const Socket = WebSocket as unknown as new (url: string, options: object) => WebSocket;
const connect = async () => {
  const socket = new Socket(`${base.replace("http", "ws")}/live`, {
    headers: { "x-api-key": process.env.AUCTION_KEY },
  });
  await new Promise((resolve, reject) => {
    socket.addEventListener("open", resolve);
    socket.addEventListener("error", reject);
  });
  return new OperationClient(socket);
};
const auction = await connect();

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

// Follow the prices, lose the connection and continue without a gap.
const bidder = await connect();
let watcher = await connect();
const offer = (amount: number) => bidder.call("lots.bid", { lot: "clock", amount });
const prices = await watcher.follow("lots.follow", undefined);
assert.equal(prices.reply.resumed, false);
let next = prices.reply.snapshot?.[0]?.price ?? assert.fail("no snapshot");
await offer(++next);
for await (const { data, skipped } of prices) {
  assert.deepEqual([data.id, data.price, skipped], ["clock", next, 0]);
  break;
}
const position = prices.position;
// Leaving the loop unsubscribed, so the same connection may follow again.
const again = await watcher.follow("lots.follow", undefined, { after: position });
assert.equal(again.reply.resumed, true);
watcher.close();
await watcher.closed;
const ended = code((async () => { for await (const _ of again); })());
assert.equal((await ended).code, "connection_closed");

// Two bids nobody followed: the newest price arrives and says what it replaced.
await offer(++next);
await offer(++next);
watcher = await connect();
const leave = new AbortController();
const back = await watcher.follow("lots.follow", undefined, { after: position, signal: leave.signal });
assert.deepEqual([back.reply.resumed, back.reply.snapshot], [true, undefined]);
const seen: number[] = [];
for await (const { data, skipped } of back) {
  seen.push(data.price, skipped);
  // Aborting ends the loop without an error.
  leave.abort();
}
assert.deepEqual(seen, [next, 1]);

// A browser does the same with EventSource and the id it saw last.
const events = await fetch(`${base}/lots/events`, { headers: { "last-event-id": position } });
const reader = events.body!.pipeThrough(new TextDecoderStream()).getReader();
let text = "";
while (text.split("\n\n").length < 3) text += (await reader.read()).value ?? assert.fail("ended");
const [first, second] = text.split("\n\n");
assert.match(first!, /^event: followed\nid: .*\ndata: .*"resumed":true/);
assert.equal(second!.split("\n")[0], `id: ${back.position}`);
await reader.cancel();
watcher.close();
bidder.close();

// A page cannot send the key as a header. It says it in its first message, and
// need not wait for the answer.
const page = await OperationClient.connect(`${base.replace("http", "ws")}/browser`);
const name = page.call("session.open", { key: process.env.AUCTION_KEY! });
const lots = page.call("lots.list");
assert.equal(await name, "example-bidder");
assert.equal((await lots)[0]?.price, next);
page.close();
const stranger = await OperationClient.connect(`${base.replace("http", "ws")}/browser`);
assert.equal((await code(stranger.call("lots.list"))).status, 401);
await stranger.closed;

// The key has leaked: giving it up ends every connection that used it.
const leaked = await connect();
const headers = { "x-api-key": process.env.AUCTION_KEY! };
const revoked = await fetch(`${base}/key/revocation`, { method: "POST", headers });
assert.equal(await revoked.json(), 1);
assert.deepEqual(await leaked.closed, { code: 1008, reason: "key_revoked" });
await assert.rejects(connect());

// Wrong names and inputs do not compile.
// @ts-expect-error a live operation is followed, not called
void (() => auction.call("lots.follow"));
// @ts-expect-error an ordinary operation has no events
void (() => auction.follow("lots.list", undefined));
// @ts-expect-error unknown operation
void (() => auction.call("lots.delete"));
// @ts-expect-error missing member
void (() => auction.call("lots.bid", { lot: "clock" }));
// @ts-expect-error this operation takes nothing
void (() => auction.call("lots.list", { lot: "clock" }));

console.log("client: ok");
