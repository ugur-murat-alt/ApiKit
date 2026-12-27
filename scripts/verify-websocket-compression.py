"""Checks compression against the `websockets` package, which uses C zlib.

    python3 scripts/verify-websocket-compression.py SERVER_BINARY

SERVER_BINARY is the `compression_cost` example of `examples/auction`.
"""
import asyncio
import json
import subprocess
import sys

import websockets
from websockets.asyncio.client import connect
from websockets.extensions.permessage_deflate import ClientPerMessageDeflateFactory

LENGTHS = [0, 1, 1023, 1024, 16_384, 32_768, 32_769, 300_000, 3_000_000]


async def reply(socket, call_id, op, value):
    await socket.send(json.dumps({"id": call_id, "op": op, "input": value}, ensure_ascii=False))
    whole = ""
    while True:
        text = await socket.recv()
        assert isinstance(text, str)
        head, line, part = text.partition("\n")
        if not line:
            return json.loads(text)
        whole += part
        if json.loads(head)["part"] == "last":
            return json.loads(whole)


async def check(url, name, **offer):
    factory = ClientPerMessageDeflateFactory(**offer)
    async with connect(url, compression=None, extensions=[factory], max_size=None) as socket:
        assert [it.name for it in socket.protocol.extensions] == ["permessage-deflate"], name
        for length in LENGTHS:
            text = ("ünlü auction 🔨 0123456789 " * (length // 20 + 1))[:length]
            answer = await reply(socket, 1, "echo", text)
            assert answer["result"] == text, f"{name}: {length}"
        plain = await reply(socket, 2, "plain", 500_000)
        words = await reply(socket, 3, "words", 500_000)
        assert plain["result"] == words["result"]
    print(f"ok websockets {websockets.__version__}, {name}")


async def main():
    server = subprocess.Popen([sys.argv[1], "page", "0"], stdout=subprocess.PIPE, text=True)
    try:
        url = f"ws://127.0.0.1:{int(server.stdout.readline())}/socket"
        await check(url, "default", client_max_window_bits=True)
        await check(url, "small window", client_max_window_bits=9)
        await check(url, "no context", client_no_context_takeover=True, server_no_context_takeover=True)
    finally:
        server.kill()
        server.wait()


asyncio.run(asyncio.wait_for(main(), 60))
