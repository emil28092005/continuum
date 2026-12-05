"""Search the published GitHub source snapshot without naming a file."""
import base64
from collections import Counter
import json
import os
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from threading import Event, Thread
from urllib.parse import urlsplit

from git_branches import push, send
from smoke import Client, wait_for

REPO = "example-team/index-fixture"
FIRST, NEXT, FIRST_TREE, NEXT_TREE, FIRST_BLOB, NEXT_BLOB, COMMON_BLOB, SKIPPED_BLOB, WORK, WORK_TREE, WORK_BLOB, LOG_BLOB = (
    digit * 40 for digit in "abcdef125678"
)
WORK_BRANCH = "feature/visual"
WORK_PATH = "src/Rail.cs"
FIRST_PATH = "src/Dispatch.cs"
NEXT_PATH = "src/Queue.cs"
FIRST_CODE = "// neutral boilerplate\n" * 170 + """
internal void ReleasePendingBuilders()
{
    crewReservation.Cancel();
}
"""
NEXT_CODE = """
internal void ReorderIncubationQueue()
{
    slots.SortByReadiness();
    Atmosphere.Layout();
}
"""
COMMON_CODE = """internal static class Atmosphere
{
    internal const float AirDensity = 1.225f;
    internal static void Layout() {}
}
"""
LOG_PATH = "PROJECT_LOG.md"
BLOBS = {
    FIRST_BLOB: FIRST_CODE,
    NEXT_BLOB: NEXT_CODE,
    COMMON_BLOB: COMMON_CODE,
    WORK_BLOB: "internal void InspectShaftRail() { DispatchCrew(); }\n",
    LOG_BLOB: "# Project log\n\nThe visual workstream installs a new lift rail.\n",
    SKIPPED_BLOB: '{"api_key":"synthetic-secret"}\n',
}


def entry(path, sha, size=None):
    return {"path": path, "type": "blob", "mode": "100644", "sha": sha,
            "size": len(BLOBS[sha].encode()) if size is None else size}


class GitHub(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_GET(self):
        request = urlsplit(self.path)
        root = "/repos/" + REPO
        self.server.requests[request.path] += 1
        head = self.server.head
        if request.path == root:
            data = {"default_branch": "develop"}
        elif request.path == root + "/branches":
            data = [{"name": "develop", "commit": {"sha": head}}]
            if self.server.work:
                data.append({"name": WORK_BRANCH, "commit": {"sha": WORK}})
        elif request.path == root + "/branches/develop":
            data = {"name": "develop", "commit": {"sha": head}}
        elif request.path == root + "/commits":
            data = [{"sha": head, "commit": {"message": "Fixture checkpoint"}}]
        elif request.path in [root + "/git/commits/" + sha for sha in (FIRST, NEXT, WORK)]:
            sha = request.path.split("/")[-1]
            data = {"tree": {"sha": {FIRST: FIRST_TREE, NEXT: NEXT_TREE, WORK: WORK_TREE}[sha]},
                    "committer": {"date": "2026-12-04T12:00:00Z"}}
        elif request.path in [root + "/git/trees/" + sha for sha in (FIRST_TREE, NEXT_TREE)]:
            primary = entry(FIRST_PATH, FIRST_BLOB) if request.path.endswith(FIRST_TREE) else entry(NEXT_PATH, NEXT_BLOB)
            data = {"truncated": False, "tree": [
                primary, entry("src/Atmosphere.cs", COMMON_BLOB),
                entry("src/EmbeddedExample.json", SKIPPED_BLOB),
                entry(".env", "3" * 40, 12), entry("textures/ground.png", "4" * 40, 16),
            ]}
        elif request.path == root + "/git/trees/" + WORK_TREE:
            data = {"truncated": False, "tree": [
                entry(WORK_PATH, WORK_BLOB), entry("src/Atmosphere.cs", COMMON_BLOB), entry(LOG_PATH, LOG_BLOB),
            ]}
        elif request.path.startswith(root + "/git/blobs/") and request.path.split("/")[-1] in BLOBS:
            sha = request.path.split("/")[-1]
            if sha == NEXT_BLOB:
                self.server.updating.set()
                self.server.allow_update.wait(timeout=10)
            blob = BLOBS[sha].encode()
            data = {"sha": sha, "size": len(blob), "encoding": "base64",
                    "content": base64.encodebytes(blob).decode()}
        elif request.path == root + "/contents":
            data = []
        else:
            self.send_error(404)
            return
        body = json.dumps(data).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


def main():
    api = urlsplit(os.environ["GITHUB_TEST_API_BASE"])
    with ThreadingHTTPServer(("127.0.0.1", api.port), GitHub) as github:
        github.head, github.requests, github.work = FIRST, Counter(), True
        github.updating, github.allow_update = Event(), Event()
        Thread(target=github.serve_forever, daemon=True).start()
        try:
            owner, outsider = Client(), Client()
            space = owner.login("owner")["workspaces"][0]
            outsider.login("outsider")
            project = "/api/v1/projects/" + next(row["id"] for row in space["projects"] if row["key"] == "PLT")
            owner.call(project + "/settings", "PATCH", {"ai_enabled": True}, 204)
            repos = project + "/repositories"
            turns = project + "/assistant/turns"
            hook = owner.call(repos, "POST", {"full_name": REPO, "track_all": True}, 201)
            repo_id = hook["id"]
            outsider.call(repos, expected=404)

            def wait_repo(condition):
                rows = wait_for(owner, repos, lambda items: any(
                    row["id"] == repo_id and condition(row) for row in items
                ), duration=20)
                return next(row for row in rows if row["id"] == repo_id)

            old = wait_repo(lambda row: row["import_status"] == "succeeded")
            assert "index_status" in old, "the repository has no source indexing job"

            def indexed(sha):
                row = wait_repo(lambda row: row.get("index_status") == "failed"
                                or (row.get("index_status") == "succeeded" and row.get("indexed_head") == sha))
                assert row["index_status"] == "succeeded", row.get("index_error")
                assert row["indexed_branch"] == "develop"
                assert row["indexed_files"] == 2

            def ask(question):
                turn = owner.call(turns, "POST", {"question": question}, 202)["id"]
                items = wait_for(owner, turns, lambda items: any(
                    row["id"] == turn and row["status"] in ("succeeded", "failed") for row in items
                ), duration=30)
                answer = next(row for row in items if row["id"] == turn)
                assert answer["status"] == "succeeded", answer
                return answer["citations"]

            indexed(FIRST)
            branches = owner.call(repos + "/" + repo_id + "/branches")["items"]
            assert any(row["name"] == WORK_BRANCH and row.get("indexed_head") == WORK for row in branches), branches
            from_work = ask("How does the lift inspect the shaft rail?")
            assert any(f"/blob/{WORK}/{WORK_PATH}#L" in item["href"] for item in from_work), from_work
            named = ask("Explain InspectShaftRail in branch " + WORK_BRANCH)
            assert any(f"/blob/{WORK}/{WORK_PATH}#L" in item["href"] for item in named), named
            assert not any(f"/blob/{FIRST}/" in item["href"] for item in named), named
            both = ask("Verify branch comparison of ReleasePendingBuilders and InspectShaftRail in branch develop and " + WORK_BRANCH)
            assert any(f"/blob/{FIRST}/" in item["href"] for item in both), both
            assert any(f"/blob/{WORK}/" in item["href"] for item in both), both
            log = ask("Project log")
            assert any(f"/blob/{WORK}/{LOG_PATH}" in item["href"] for item in log), log
            matches = ask("How does the game release pending builders?")
            assert any(item["kind"] == "repository_code"
                       and f"/blob/{FIRST}/{FIRST_PATH}#L" in item["href"] for item in matches), matches
            translated = ask("Как снять бронь бригады?")
            assert any(f"/blob/{FIRST}/{FIRST_PATH}#L" in item["href"] for item in translated), translated
            assert not any(path.split("/")[-1] in {"3" * 40, "4" * 40}
                           for path in github.requests), github.requests

            github.head = NEXT
            event = push("refs/heads/develop", FIRST, NEXT, [NEXT])
            event["repository"] = {"full_name": REPO, "default_branch": "develop"}
            send(hook, event)
            assert github.updating.wait(timeout=10), "the new commit did not start indexing"
            assert ask("How does the game release pending builders?")[0]["kind"] == "repository_code"
            github.allow_update.set()
            indexed(NEXT)
            result = ask("How does the game reorder the incubation queue?")
            assert any(f"/blob/{NEXT}/{NEXT_PATH}#L" in item["href"] for item in result), result
            assert not any(FIRST_PATH in item["href"] for item in ask("How does it release pending builders?"))
            owner.call(turns, "POST", {"question": "Создай контекстный файл notes.json"}, 202)
            wait_for(owner, project + "/assistant/context", lambda files: bool(files))
            combined = ask("Verify combined context for the incubation queue and aurora-banking-marker")
            assert {item["kind"] for item in combined} >= {"repository_code", "repository_overview", "task", "context_file", "document"}, combined
            assert any("/src/Atmosphere.cs#L" in item["href"] for item in combined), combined
            assert any(f"/blob/{NEXT}/{NEXT_PATH}#L" in item["href"] for item in combined), combined
            assert github.requests[f"/repos/{REPO}/git/blobs/{COMMON_BLOB}"] == 1, github.requests
            github.work = False
            event = push("refs/heads/" + WORK_BRANCH, WORK, "0" * 40, [], deleted=True)
            event["repository"] = {"full_name": REPO, "default_branch": "develop"}
            send(hook, event)
            wait_repo(lambda row: row.get("indexed_branch_count") == 1 and row.get("index_status") == "succeeded")
            assert not any(f"/blob/{WORK}/" in item["href"] for item in ask("Where is InspectShaftRail?"))
        finally:
            github.allow_update.set()
            github.shutdown()
    print("PASS  coherent branch context, related files, unified sources, incremental snapshots, and project isolation")


if __name__ == "__main__":
    main()
