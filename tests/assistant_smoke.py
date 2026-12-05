"""Verify clean startup, text requirements, scoped MCP and grounded assistant replies."""
from concurrent.futures import ThreadPoolExecutor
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


def mcp_result(token, name, arguments=None):
    reply = rpc(token, "tools/call", {"name": name, "arguments": arguments or {}})
    assert "result" in reply and not reply["result"].get("isError"), reply
    return json.loads(reply["result"]["content"][0]["text"])


def check_changes(owner, token, base, other, task):
    start = mcp_result(token, "get_changes_since")
    assert start["items"] == [] and not start["has_more"], start
    cursor = start["next_cursor"]
    foreign = owner.call(other + "/mcp-tokens", "POST", {"label": "Другой проект"}, 201)["token"]
    foreign_cursor = mcp_result(foreign, "get_changes_since")["next_cursor"]
    invalid = rpc(token, "tools/call", {"name": "get_changes_since", "arguments": {"cursor": foreign_cursor}})
    assert invalid["result"]["isError"], invalid

    doc = owner.call(base + "/artifacts", "POST", {"title": "Второй документ", "content": "Правила запуска."}, 201)
    owner.call(other + "/tasks", "POST", {"title": "Чужое изменение"}, 201)
    owner.call(base + f"/tasks/{task['id']}/links", "POST", {"artifact_id": doc["id"]}, 204)
    args = {"cursor": cursor, "limit": 1}
    first = mcp_result(token, "get_changes_since", args)
    assert first["has_more"] and len(first["items"]) == 1, first
    item = first["items"][0]
    assert item["kind"] == "document.published" and item["details"]["version_id"] == doc["version_id"], item
    assert mcp_result(token, "get_changes_since", args) == first

    second = mcp_result(token, "get_changes_since", {"cursor": first["next_cursor"], "limit": 1})
    assert not second["has_more"] and len(second["items"]) == 1, second
    item = second["items"][0]
    assert item["kind"] == "task.updated" and item["details"]["task_key"] == task["key"], item
    empty = mcp_result(token, "get_changes_since", {"cursor": second["next_cursor"]})
    assert empty["items"] == [] and empty["next_cursor"] == second["next_cursor"], empty

    def create_task(number):
        return owner.call(base + "/tasks", "POST", {"title": f"Параллельная задача {number}"}, 201)["id"]

    with ThreadPoolExecutor(max_workers=4) as pool:
        created = set(pool.map(create_task, range(8)))
    seen = []
    page_cursor = empty["next_cursor"]
    for _ in range(4):
        page = mcp_result(token, "get_changes_since", {"cursor": page_cursor, "limit": 2})
        assert len(page["items"]) == 2, page
        seen.extend(row["details"]["task_id"] for row in page["items"] if row["kind"] == "task.created")
        page_cursor = page["next_cursor"]
    assert not page["has_more"] and len(seen) == len(created) and set(seen) == created, seen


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
    assert {tool["name"] for tool in tools} == {
        "search_project", "list_documents", "read_document", "get_task_context",
        "list_repositories", "list_repository_files", "read_repository_file", "read_context_file", "get_changes_since",
    }
    assert all(tool["annotations"]["readOnlyHint"] for tool in tools)

    def call(name, arguments=None):
        return rpc(token, "tools/call", {"name": name, "arguments": arguments or {}})

    def output(name, arguments=None):
        return json.loads(call(name, arguments)["result"]["content"][0]["text"])

    assert [item["id"] for item in output("list_documents")] == [doc["id"]]
    assert call("read_document", {"artifact_id": other_doc["id"]})["result"]["isError"]
    assert "Монтаж занимает 12 часов" in output("read_document", {"artifact_id": doc["id"], "section_key": "intro"})["text"]
    assert output("get_task_context", {"task_key": task["key"]})["task"]["id"] == task["id"]
    assert call("create_task")["error"]["code"] == -32602
    check_changes(owner, token, base, other, task)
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
