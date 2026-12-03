"""Exercise GitHub import with paginated, read-only loopback responses."""
import json
import os
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from threading import Event, Thread
from urllib.parse import parse_qs, urlencode, urlsplit

from git_branches import push, send
from smoke import Client, wait_for


REPO = "example-team/import-test"
MAIN, FEATURE, SHARED, LIVE = (digit * 40 for digit in "abcd")
started, release = Event(), Event()
requests = []


def commit(sha, message, day):
    return {"sha": sha, "commit": {"message": message, "committer": {"date": f"2026-01-{day:02d}T12:00:00Z"}}}


class Fixture(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_GET(self):
        url = urlsplit(self.path)
        query = parse_qs(url.query)
        requests.append((url.path, query))
        repo = "/repos/" + REPO
        header = None
        if url.path == repo:
            data = {"default_branch": "develop"}
        elif url.path == repo + "/branches":
            assert query["per_page"] == ["100"]
            if query["page"] == ["1"]:
                data = [{"name": "develop", "commit": {"sha": MAIN}}, {"name": "feat/сборка", "commit": {"sha": FEATURE}}]
                header = '<https://unrelated.example.test/next>; rel="next"'
            else:
                assert query["page"] == ["2"]
                data = [{"name": "qa", "commit": {"sha": FEATURE}}]
        elif url.path == repo + "/commits":
            assert query["per_page"] == ["20"]
            sha = query["sha"][0]
            started.set()
            release.wait(timeout=10)
            assert sha in (MAIN, FEATURE)
            data = [commit(sha, "Проверка сборки" if sha == FEATURE else "Версия механики", 2),
                    commit(SHARED, "PLT-021 Подготовить ресурсы", 1)]
        else:
            self.send_error(404)
            return
        body = json.dumps(data).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        if header:
            self.send_header("Link", header)
        self.end_headers()
        self.wfile.write(body)


def main():
    api = urlsplit(os.environ["GITHUB_TEST_API_BASE"])
    server = ThreadingHTTPServer(("127.0.0.1", api.port), Fixture)
    thread = Thread(target=server.serve_forever, daemon=True)
    thread.start()
    try:
        owner, viewer = Client(), Client()
        space = owner.login("owner")["workspaces"][0]
        viewer.login("viewer")
        project = next(project for project in space["projects"] if project["key"] == "PLT")
        route = "/api/v1/projects/" + project["id"]
        repos = route + "/repositories"
        hook = owner.call(repos, "POST", {"full_name": REPO, "track_all": True}, 201)
        path = repos + "/" + hook["id"]
        assert started.wait(timeout=10), "connection did not start an automatic import"
        viewer.call(path + "/import", "POST", expected=403)
        push_data = push("refs/heads/develop", MAIN, LIVE, [LIVE])
        push_data["repository"] = {"full_name": REPO, "default_branch": "develop"}
        send(hook, push_data)
        release.set()

        def finished(last=None):
            rows = wait_for(owner, repos, lambda rows: any(
                row["id"] == hook["id"] and row["import_status"] in ("succeeded", "failed")
                and (last is None or row["last_import_at"] != last) for row in rows
            ), duration=30)
            row = next(row for row in rows if row["id"] == hook["id"])
            assert row["import_status"] == "succeeded", row["import_error"]
            return row

        state = finished()
        assert state["branch_count"] == 3 and state["branch"] == "develop" and state["head"] == LIVE
        assert [branch["name"] for branch in viewer.call(path + "/branches")["items"]] == ["develop", "feat/сборка", "qa"]
        assert state["last_import_at"] and state["import_note"] is None and state["webhook_ok_at"]
        commits_path = route + "/commits?" + urlencode({"repository": hook["id"]})
        commits = viewer.call(commits_path)
        assert len(commits) == 4 and len({commit["sha"] for commit in commits}) == 4
        shared = next(commit for commit in commits if commit["sha"] == SHARED)
        assert set(shared["branches"]) == {"develop", "feat/сборка", "qa"} and shared["committed_at"]
        assert shared["tasks"][0]["key"] == "PLT-021"
        assert {commit["sha"] for commit in viewer.call(commits_path + "&" + urlencode({"branch": "qa"}))} == {SHARED, FEATURE}
        assert len(viewer.call(route + "/pushes?" + urlencode({"repository": hook["id"]}))["items"]) == 1
        assert sum(path.endswith("/commits") for path, _ in requests) == 2
        owner.call(path + "/import", "POST", expected=202)
        finished(state["last_import_at"])
        assert len(viewer.call(commits_path)) == 4
        assert sum(path.endswith("/commits") for path, _ in requests) == 2
        send(hook, dict(push_data, after="invalid"), expected=422)
        assert any(row["id"] == hook["id"] and row["webhook_error"] for row in owner.call(repos))
        send(hook, push_data)
    finally:
        release.set()
        server.shutdown()
        server.server_close()
    print("PASS  automatic branch import, fixed-origin pagination, deduplication, webhook diagnostics and concurrent push")


if __name__ == "__main__":
    main()
