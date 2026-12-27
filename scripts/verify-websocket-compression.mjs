// Checks compression against `ws` and the WebSocket of Node itself.
//
//   node scripts/verify-websocket-compression.mjs SERVER_BINARY WS_PACKAGE_DIRECTORY
//
// SERVER_BINARY is the `compression_cost` example of `examples/auction`.
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { once } from "node:events";
import { createRequire } from "node:module";
import { resolve } from "node:path";

const [binary, directory] = process.argv.slice(2);
const Client = createRequire(import.meta.url)(resolve(directory));
const server = spawn(binary, ["page", "0"], { stdio: ["ignore", "pipe", "inherit"] });
const port = Number(String((await once(server.stdout, "data"))[0]).trim());
const url = `ws://127.0.0.1:${port}/socket`;
const limit = setTimeout(() => {
  console.error("too slow");
  server.kill();
  process.exit(1);
}, 60_000);

/// Joins the parts of long replies and hands each message to who waits for it.
function calls(send) {
  const waiting = new Map();
  const parts = new Map();
  const events = [];
  return {
    events,
    expect: (id) => new Promise((done) => waiting.set(id, done)),
    ask(id, op, input, options) {
      const reply = this.expect(id);
      send(JSON.stringify({ id, op, input }), options);
      return reply;
    },
    take(data) {
      const end = data.indexOf("\n");
      let text = data;
      if (end >= 0) {
        const head = JSON.parse(data.slice(0, end));
        text = (parts.get(head.id) ?? "") + data.slice(end + 1);
        parts.set(head.id, text);
        if (head.part !== "last") return;
        parts.delete(head.id);
      }
      const message = JSON.parse(text);
      if (message.data) events.push(message);
      else waiting.get(message.id)(message);
    },
  };
}

const lengths = [0, 1, 100, 1023, 1024, 1025, 16_384, 32_768, 32_769, 65_536, 300_000, 3_000_000];
const words = (length) => "ünlü auction 🔨 0123456789 ".repeat(length / 20 + 1).slice(0, length).toWellFormed();
/// Text that hardly shrinks.
function noise(length) {
  let state = 7;
  return Array.from({ length }, () => {
    state = (Math.imul(state, 1_103_515_245) + 12_345) >>> 0;
    return String.fromCharCode(35 + ((state >>> 16) % 56));
  }).join("");
}

try {
  // `ws` with each way to offer, compressing nothing, much and everything.
  for (const [name, perMessageDeflate, agrees] of [
    ["as a browser", true, true],
    ["everything", { threshold: 0 }, true],
    ["small window", { threshold: 0, clientMaxWindowBits: 9 }, true],
    ["level 0", { threshold: 0, zlibDeflateOptions: { level: 0 } }, true],
    ["no context", { clientNoContextTakeover: true, serverNoContextTakeover: true, threshold: 0 }, true],
    ["window of the server", { serverMaxWindowBits: 10 }, false],
    ["not offered", false, false],
  ]) {
    const socket = new Client(url, { perMessageDeflate });
    await once(socket, "open");
    assert.equal(socket.extensions.includes("permessage-deflate"), agrees, name);
    const client = calls((text, options) => socket.send(text, options));
    socket.on("message", (data, binary) => {
      assert(!binary);
      client.take(String(data));
    });
    for (const length of lengths) {
      for (const text of [words(length), noise(length)]) {
        const reply = await client.ask(1, "echo", text);
        assert(reply.result === text, `${name}: ${length}`);
      }
    }
    // Many at once, and long ones between short ones.
    const many = lengths.slice(0, 7).map((length, id) => client.ask(id, "echo", words(length)));
    for (const [id, reply] of (await Promise.all(many)).entries()) {
      assert(reply.result === words(lengths[id]), name);
    }
    // One message in fragments, with a ping between them.
    const whole = JSON.stringify({ id: "cut", op: "echo", input: words(50_000) });
    const cut = client.expect("cut");
    for (let at = 0; at < whole.length; at += 9000) {
      socket.send(whole.slice(at, at + 9000), { fin: at + 9000 >= whole.length });
      socket.ping("between");
    }
    assert((await cut).result === words(50_000), `${name}: fragments`);
    // The same text with and without compression, by its bytes on the network.
    const received = async (op) => {
      const before = socket._socket.bytesRead;
      const { result } = await client.ask(op, op, 500_000);
      return [socket._socket.bytesRead - before, result];
    };
    const [plain, first] = await received("plain");
    const [packed, second] = await received("words");
    assert(first === second);
    assert.equal(packed * 2 < plain, agrees, `${name}: ${packed} of ${plain} bytes`);
    await client.ask("follow", "follow", null);
    await new Promise((done) => setTimeout(done, 1200));
    assert(client.events.length >= 3 && client.events.every(({ data }) => data.lots.length === 1000));
    socket.close(1000);
    const [code] = await once(socket, "close");
    assert.equal(code, 1000);
    console.log(`ok ws, ${name}: ${packed} of ${plain} bytes`);
  }

  const socket = new WebSocket(url);
  await once(socket, "open");
  assert(socket.extensions.includes("permessage-deflate"), "Node itself did not agree");
  const client = calls((text) => socket.send(text));
  socket.addEventListener("message", ({ data }) => client.take(data));
  for (const length of lengths) {
    for (const text of [words(length), noise(length)]) {
      assert((await client.ask(1, "echo", text)).result === text, `Node: ${length}`);
    }
  }
  socket.close();
  await once(socket, "close");
  console.log(`ok WebSocket of Node ${process.version}`);
} finally {
  clearTimeout(limit);
  server.kill();
}
