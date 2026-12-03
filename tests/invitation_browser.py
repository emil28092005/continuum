"""Verify first-time OIDC entry from a project invite shown by the UI."""
import os

from playwright.sync_api import expect, sync_playwright

from smoke import Client, ORIGIN


owner = Client()
space = owner.login("owner")["workspaces"][0]
project = owner.call("/api/v1/workspaces/" + space["id"] + "/projects", "POST", {
    "name": "Проект для нового участника", "key": "GUEST",
}, 201)
with sync_playwright() as playwright:
    browser = playwright.chromium.launch(
        executable_path=os.getenv("CHROMIUM_BIN"), args=["--no-sandbox", "--disable-dev-shm-usage"],
    )
    manager = browser.new_page(viewport={"width": 390, "height": 844}, permissions=["clipboard-read", "clipboard-write"])
    manager.goto(ORIGIN + "/#assistant/" + project["id"])
    manager.get_by_role("button", name="Алина Ветрова").click()
    manager.get_by_role("button", name="Меню", exact=True).click()
    manager.get_by_role("button", name="Меню проекта", exact=True).click()
    manager.get_by_role("link", name="Команда", exact=True).click()
    expect(manager.get_by_text(project["name"], exact=True).last).to_be_visible()
    manager.get_by_role("button", name="Пригласить", exact=True).click()
    dialog = manager.get_by_role("dialog", name="Пригласить в проект")
    dialog.get_by_label("Email").fill("reviewer@example.test")
    dialog.get_by_label("Роль").select_option("viewer")
    dialog.get_by_role("button", name="Создать приглашение").click()
    ready = manager.get_by_role("dialog", name="Приглашение готово")
    expect(ready).to_be_visible()
    ready.get_by_role("button", name="Скопировать ссылку").click()
    expect(ready.get_by_role("button", name="Скопировано")).to_be_visible()
    invite = manager.evaluate("navigator.clipboard.readText()")
    assert invite == ready.get_by_label("Ссылка").input_value() and "/#invite=" in invite
    assert manager.evaluate("document.documentElement.scrollWidth === window.innerWidth")

    mismatch = owner.call("/api/v1/projects/" + project["id"] + "/invitations", "POST", {
        "email": "someone-else@example.test", "role": "viewer",
    }, 201)
    other = browser.new_page()
    other.goto(mismatch["url"])
    other.get_by_role("button", name="Войти через OIDC").click()
    expect(other.get_by_role("alert")).to_contain_text("предназначено для другой учётной записи")
    assert other.request.get(ORIGIN + "/api/v1/me").status == 401

    guest = browser.new_page(viewport={"width": 1200, "height": 800})
    login_calls = []
    guest.on("request", lambda request: login_calls.append((request.method, request.url))
             if "/auth/login" in request.url else None)
    guest.goto(invite)
    guest.get_by_role("button", name="Войти через OIDC").click()
    expect(guest.get_by_role("heading", name="Ассистент", exact=True)).to_be_visible()
    assert guest.url.endswith("/#assistant/" + project["id"])
    assert login_calls == [("POST", ORIGIN + "/auth/login")]
    me = guest.request.get(ORIGIN + "/api/v1/me").json()
    assert [project["id"] for space in me["workspaces"] for project in space["projects"]] == [project["id"]]
    guest.get_by_role("button", name="Меню проекта", exact=True).click()
    expect(guest.get_by_role("link", name="Внешние агенты", exact=True)).to_be_visible()
    expect(guest.get_by_role("link", name="Настройки", exact=True)).to_have_count(0)
    guest.get_by_role("link", name="Команда", exact=True).click()
    expect(guest.get_by_text("OIDC Reviewer (вы)", exact=True)).to_be_visible()
    expect(guest.get_by_role("button", name="Пригласить", exact=True)).to_have_count(0)
    print("PASS  mobile invite copy, OIDC email mismatch, first-time login and direct project entry")
    browser.close()
