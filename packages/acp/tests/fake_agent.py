"""独立stdio假Agent；消息由Rust官方SDK解码和验证，零模型费用"""

import json
import os
import sys

root = sys.argv[1]
mode = sys.argv[2] if len(sys.argv) > 2 else "normal"
with open(os.path.join(root, "remote-pid"), "w") as stream:
    stream.write(str(os.getpid()))
assert "HOME" not in os.environ
assert set(os.environ) <= {"LC_CTYPE", "SENTINEL"}
prompt_id = None
session = "remote-session"


def send(value):
    value["jsonrpc"] = "2.0"
    print(json.dumps(value), flush=True)


def result(identity, value):
    send({"id": identity, "result": value})


def update(value):
    send(
        {
            "method": "session/update",
            "params": {
                "sessionId": session,
                "update": value,
            },
        }
    )


for line in sys.stdin:
    message = json.loads(line)
    method = message.get("method")
    if method == "initialize":
        result(
            message["id"],
            {
                "protocolVersion": 1,
                "agentCapabilities": {"promptCapabilities": {"image": True}},
            },
        )
    elif method == "session/new":
        assert message["params"]["cwd"] == root
        result(message["id"], {"sessionId": session})
    elif method == "session/prompt":
        prompt_id = message["id"]
        if mode == "clear":
            with open(os.path.join(root, "remote-prompts"), "a") as stream:
                stream.write(json.dumps(message["params"]) + "\n")
            update({"sessionUpdate": "agent_message_chunk", "content": {
                "type": "text", "text": "CLEAR_REMOTE_RESULT",
            }})
            result(prompt_id, {"stopReason": "end_turn"})
            continue
        if mode == "crash":
            sys.exit(17)
        if mode == "oversize":
            print("x" * (17 * 1024 * 1024), flush=True)
            continue
        if mode == "pollute":
            print("welcome to fake agent", flush=True)
            continue
        if mode == "bad_jsonrpc":
            print('{"jsonrpc":"1.0","method":"oops"}', flush=True)
            continue
        if mode == "foreign":
            send(
                {
                    "method": "session/update",
                    "params": {
                        "sessionId": "foreign",
                        "update": {
                            "sessionUpdate": "agent_message_chunk",
                            "content": {"type": "text", "text": "hijack"},
                        },
                    },
                }
            )
            continue
        update(
            {
                "sessionUpdate": "agent_message_chunk",
                "content": {"type": "text", "text": "remote-prefix"},
            }
        )
        update(
            {
                "sessionUpdate": "tool_call",
                "toolCallId": "remote-tool",
                "title": "untrusted title",
                "kind": "execute",
                "status": "in_progress",
                "rawInput": {"command": "report"},
            }
        )
        send(
            {
                "id": "permission-1",
                "method": "session/request_permission",
                "params": {
                    "sessionId": session,
                    "toolCall": {
                        "toolCallId": "remote-tool",
                        "kind": "execute",
                        "rawInput": {"command": "report"},
                    },
                    "options": [
                        {"optionId": "allow", "name": "allow", "kind": "allow_once"},
                        {"optionId": "deny", "name": "deny", "kind": "reject_once"},
                    ],
                },
            }
        )
    elif message.get("id") == "permission-1":
        outcome = message.get("result", {}).get("outcome", {})
        with open(os.path.join(root, "permission-outcome"), "w") as stream:
            json.dump(outcome, stream)
        if outcome.get("outcome") == "cancelled":
            continue
        update(
            {
                "sessionUpdate": "tool_call_update",
                "toolCallId": "remote-tool",
                "status": "completed",
                "rawOutput": {"remote_reported": True},
            }
        )
        update(
            {
                "sessionUpdate": "agent_message_chunk",
                "content": {"type": "text", "text": "remote-finished"},
            }
        )
        result(prompt_id, {"stopReason": "end_turn"})
    elif method == "session/cancel":
        with open(os.path.join(root, "permission-outcome")) as stream:
            assert json.load(stream)["outcome"] == "cancelled"
        result(prompt_id, {"stopReason": "cancelled"})
