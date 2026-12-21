#!/usr/bin/env python3
"""A tiny stdio MCP server for tests: tools/list, tools/call and ping."""
import json
import sys


def main():
    for line in sys.stdin:
        line = line.strip()
        if not line:
            continue
        msg = json.loads(line)
        method = msg.get("method")
        mid = msg.get("id")
        params = msg.get("params") or {}
        if method == "initialize":
            res = {
                "protocolVersion": "2025-06-18",
                "serverInfo": {"name": "fake", "version": "1.0"},
                "instructions": "",
                "capabilities": {"tools": {}},
            }
        elif method == "tools/list":
            res = {
                "tools": [
                    {
                        "name": "echo",
                        "description": "Echo the text back",
                        "inputSchema": {
                            "type": "object",
                            "properties": {"text": {"type": "string"}},
                            "required": ["text"],
                        },
                    },
                    {
                        "name": "fail",
                        "description": "A tool that reports failure",
                        "inputSchema": {"type": "object", "properties": {}},
                    },
                ]
            }
        elif method == "tools/call":
            name = params.get("name")
            args = params.get("arguments") or {}
            if name == "echo":
                res = {"content": [{"type": "text", "text": "echo:" + str(args.get("text", ""))}]}
            elif name == "fail":
                res = {"content": [{"type": "text", "text": "boom"}], "isError": True}
            else:
                res = {"content": [{"type": "text", "text": "unknown"}], "isError": True}
        elif method == "ping":
            res = {}
        else:
            if mid is not None:
                print(
                    json.dumps(
                        {
                            "jsonrpc": "2.0",
                            "id": mid,
                            "error": {"code": -32601, "message": "method not found: " + str(method)},
                        }
                    ),
                    flush=True,
                )
            continue
        if mid is not None:
            print(json.dumps({"jsonrpc": "2.0", "id": mid, "result": res}), flush=True)


if __name__ == "__main__":
    main()
