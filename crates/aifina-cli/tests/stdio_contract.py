"""Validate the public SDK contract using only the Python standard library."""
import json
from pathlib import Path
import os
import subprocess
import sys
import tempfile
from threading import Timer

catalog = Path(__file__).resolve().parents[3] / "plan/examples/schemas/aifina-dev-mcp-tools.v1.schema.json"
schema = json.loads(catalog.read_text())
with subprocess.Popen([sys.argv[1], "mcp", "dev"], stdin=subprocess.PIPE,
                      stdout=subprocess.PIPE, text=True) as server:
    def exchange(method, request_id, **params):
        request = dict(jsonrpc="2.0", id=request_id, method=method, params=params)
        server.stdin.write(json.dumps(request) + "\n")
        server.stdin.flush()
        return json.loads(server.stdout.readline())["result"]

    deadline = Timer(4, server.kill)
    deadline.start()
    try:
        info = exchange("initialize", 0, protocolVersion="2025-11-25",
                        capabilities={}, clientInfo=dict(name="sdk", version="1"))
        assert info["serverInfo"]["name"] == "aifina-dev-mcp"
        tools = exchange("tools/list", 1)["tools"]
        assert len(tools) == len(schema["oneOf"]) == 12
        for tool, declaration in zip(tools, schema["oneOf"], strict=True):
            fields = declaration["properties"]
            assert tool["name"] == fields["toolName"]["const"]
            assert tool["inputSchema"] == fields["arguments"]
        error = exchange("tools/call", 2, name="aifina_search_docs", arguments={"unexpected": True})
        assert error["isError"] and json.loads(error["content"][0]["text"])["hint"]
        server.stdin.close()
        assert server.wait(timeout=2) == 0
    finally:
        deadline.cancel()
        if server.poll() is None:
            server.kill()

# Exercise the generated page with the same validator and packaging gate as an author.
with tempfile.TemporaryDirectory() as project:
    environment = dict(os.environ)
    environment.pop("AIFINA_SDK_PG_URL", None)

    def cli(*args, expected=0):
        proc = subprocess.run([sys.argv[1], *args], cwd=project, env=environment,
                              capture_output=True, text=True, timeout=4)
        assert proc.returncode == expected, proc.stderr
        return json.loads(proc.stderr if expected else proc.stdout)

    cli("init")
    cli("add", "page")
    cli("add", "hook")
    manifest = cli("check", "--json")
    assert cli("test")["project"] == manifest
    refused = cli("pack", expected=1)
    assert refused["hint"] and "AIFINA_SDK_PG_URL" in refused["detail"]
