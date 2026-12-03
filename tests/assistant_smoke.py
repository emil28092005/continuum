"""Verify clean startup, text requirements, scoped MCP and grounded assistant replies."""
import json
import urllib.error
import urllib.request

from smoke import Client, ORIGIN, wait_for


def rpc(token, method, params=None, expected=200, origin=None):
    data = {"jsonrpc": "2.0", "id": 1, "method": method, "params": params or {}}
    headers = {"Content-Type": "application/json", "Accept": "application/json, text/event-stream",
               "Authorization": "Bearer " + token}
    if origin:
        headers["Origin"] = origin
    request = urllib.request.Request(ORIGIN + "/mcp", json.dumps(data).encode(), headers, method="POST")
    try:
        response = urllib.request.build_opener(urllib.request.ProxyHandler({})).open(request, timeout=8)
    except urllib.error.HTTPError as error:
        response = error
    with response:
        payload = response.read()
        assert response.status == expected, (method, response.status, payload[:200])
        return json.loads(payload) if expected == 200 else None


def main():
    owner = Client()
    owner.call("/auth/demo", "POST", {"account": "owner"}, 401)
    me = owner.login("local")
    assert not me["sample"] and me["workspaces"] == []
    space = owner.call("/api/v1/workspaces", "POST", {"name": "Проверка изоляции"}, 201)["id"]

    def project(name, key):
        return owner.call(f"/api/v1/workspaces/{space}/projects", "POST", {"name": name, "key": key}, 201)["id"]

    project_id = project("Проверка требований", "TEST")
    foreign_id = project("Отдельный проект", "OTHER")
    base = f"/api/v1/projects/{project_id}"
    other = f"/api/v1/projects/{foreign_id}"
    assert owner.call(base + "/assistant/turns") == []
    requirement = "Монтаж занимает 12 часов. Для начала требуются два инженера."
    doc = owner.call(base + "/artifacts", "POST", {"title": "Монтаж", "content": requirement}, 201)
    other_doc = owner.call(other + "/artifacts", "POST", {"title": "Другая механика", "content": "Субстанция фиолетовая."}, 201)
    task = owner.call(base + "/tasks", "POST", {"title": "Проверить монтаж"}, 201)
    owner.call(base + f"/tasks/{task['id']}/links", "POST", {"artifact_id": doc["id"]}, 204)
    owner.call(base + "/assistant/turns", "POST", {"question": "Сколько занимает монтаж?"}, 409)
    auth = owner.call(base + "/mcp-tokens", "POST", {"label": "Проверка"}, 201)
    token = auth["token"]
    assert owner.call(base + "/mcp-tokens")[0]["id"] == auth["id"]
    assert "token" not in owner.call(base + "/mcp-tokens")[0]
    assert rpc(token, "initialize", {"protocolVersion": "2025-11-25"})["result"]["protocolVersion"] == "2025-11-25"
    rpc(token, "tools/list", expected=403, origin="http://untrusted.example")
    tools = rpc(token, "tools/list")["result"]["tools"]
    assert len(tools) == 7 and all(tool["annotations"]["readOnlyHint"] for tool in tools)

    def call(name, arguments=None):
        return rpc(token, "tools/call", {"name": name, "arguments": arguments or {}})

    def output(name, arguments=None):
        return json.loads(call(name, arguments)["result"]["content"][0]["text"])

    assert [item["id"] for item in output("list_documents")] == [doc["id"]]
    assert call("read_document", {"artifact_id": other_doc["id"]})["result"]["isError"]
    assert "Монтаж занимает 12 часов" in output("read_document", {"artifact_id": doc["id"], "section_key": "intro"})["text"]
    assert output("get_task_context", {"task_key": task["key"]})["task"]["id"] == task["id"]
    assert call("create_task")["error"]["code"] == -32602
    owner.call(base + "/mcp-tokens/" + auth["id"], "DELETE", expected=204)
    rpc(token, "tools/list", expected=401)

    owner.call(base + "/settings", "PATCH", {"ai_enabled": True}, 204)
    ask = owner.call(base + "/assistant/turns", "POST", {"question": "Сколько занимает монтаж?"}, 202)
    turns = wait_for(owner, base + "/assistant/turns",
                     lambda rows: rows and rows[-1]["status"] in ("failed", "succeeded"), duration=40)
    turn = turns[-1]
    assert turn["id"] == ask["id"] and turn["status"] == "succeeded", turn
    assert turn["citations"] and turn["citations"][0]["quote"] in requirement
    assert doc["id"] in turn["citations"][0]["href"]
    assert owner.call(other + "/assistant/turns") == []
    print("PASS  blank startup, plain text, scoped read-only MCP, revocation, provider opt-in and grounded chat")


if __name__ == "__main__":
    main()
