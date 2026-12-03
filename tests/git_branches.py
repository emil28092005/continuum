"""Verify branch-aware push history against the local sample app."""
import hashlib
import hmac
import json
import urllib.error
import urllib.request
import uuid
from urllib.parse import urlencode

from smoke import Client


ZERO = "0" * 40
REPO = "example-team/continuum-test"


def send(hook, payload, expected=202, delivery=None):
    body = json.dumps(payload, ensure_ascii=False).encode()
    signature = hmac.new(hook["secret"].encode(), body, hashlib.sha256).hexdigest()
    request = urllib.request.Request(hook["url"], body, {
        "Content-Type": "application/json",
        "X-GitHub-Event": "push",
        "X-GitHub-Delivery": str(delivery or uuid.uuid4()),
        "X-Hub-Signature-256": f"sha256={signature}",
    })
    try:
        response = urllib.request.build_opener(urllib.request.ProxyHandler({})).open(request, timeout=12)
    except urllib.error.HTTPError as error:
        response = error
    with response:
        assert response.status == expected, (response.status, expected, response.read()[:300])


def push(ref, before, after, commits=(), **extra):
    return {
        "ref": ref, "before": before, "after": after,
        "repository": {"full_name": REPO, "default_branch": "main"},
        "commits": [{"id": sha, "message": f"Change {sha[-6:]}"} for sha in commits],
        **extra,
    }


def main():
    owner, viewer = Client(), Client()
    space = owner.login("owner")["workspaces"][0]
    viewer.login("viewer")
    project = "/api/v1/projects/" + space["projects"][0]["id"]
    repos = project + "/repositories"
    hook = owner.call(repos, "POST", {"full_name": REPO, "branch": "main"}, 201)
    path = repos + "/" + hook["id"]
    initial = "a" * 40
    feature = "feat/сборка"
    main_ref, feature_ref = "refs/heads/main", f"refs/heads/{feature}"
    send(hook, push(feature_ref, ZERO, initial, [initial]), 204)
    send(hook, push(main_ref, ZERO, initial, [initial], created=True))
    viewer.call(path, "PATCH", {"track_all": True}, 403)
    upgraded = owner.call(path, "PATCH", {"track_all": True})
    assert upgraded["url"] == hook["url"] and upgraded["secret"] == hook["secret"] and upgraded["track_all"]
    send(hook, push("refs/tags/demo", ZERO, initial), 204)
    send(hook, push(feature_ref, ZERO, initial, [initial]))

    hashes = [f"{number:040x}" for number in range(1, 64)]
    # Keep a payload above the general API limit and over the old 50-commit cap.
    payload = push(feature_ref, initial, hashes[-1], hashes[:-1], files=["x" * (1024 * 1024)])
    payload["head_commit"] = {"id": hashes[-1], "message": "Last commit"}
    delivery = uuid.uuid4()
    send(hook, payload, delivery=delivery)
    send(hook, payload, 204, delivery)
    send(hook, dict(payload, forced=True), 409, delivery)

    filter_path = project + "/pushes?" + urlencode({"repository": hook["id"], "branch": feature})
    history = viewer.call(filter_path)["items"]
    assert len(history) == 2 and history[0]["after_sha"] == hashes[-1]
    assert not history[0]["partial"] and history[0]["commit_count"] == len(hashes)
    first = project + "/pushes/" + history[0]["id"] + "/commits"
    all_hashes = []
    after = 0
    while after is not None:
        page = viewer.call(first + f"?after={after}")
        all_hashes.extend(commit["sha"] for commit in page["items"])
        after = page["next"]
    assert all_hashes == hashes
    commits = viewer.call(project + "/commits")
    same = [commit for commit in commits if commit["sha"] == initial]
    assert len(same) == 1 and set(same[0]["branches"]) == {feature, "main"}

    send(hook, push(feature_ref, hashes[-1], ZERO, deleted=True))
    newest = viewer.call(filter_path)["items"][0]
    assert newest["deleted"] and not newest["partial"] and newest["commit_count"] == 0
    send(hook, push(feature_ref, ZERO, hashes[-1]))
    send(hook, push(feature_ref, hashes[-1], initial, forced=True))
    state = next(repo for repo in owner.call(repos) if repo["id"] == hook["id"])
    assert state["branch"] == "main" and state["head"] == initial and state["branch_count"] == 2
    assert viewer.call(filter_path)["items"][0]["forced"] and viewer.call(filter_path)["items"][0]["partial"]
    main_pushes = viewer.call(project + "/pushes?" + urlencode({"repository": hook["id"], "branch": "main"}))
    assert len(main_pushes["items"]) == 1
    print("PASS  all branches, signed push replay, branch lifecycle, primary head, shared commits and full push pagination")


if __name__ == "__main__":
    main()
