"""Verify the chat composer and pending invitations on a local sample project."""
import os
import re

from playwright.sync_api import expect, sync_playwright

from smoke import Client, ORIGIN


with sync_playwright() as playwright:
    browser = playwright.chromium.launch(
        executable_path=os.getenv("CHROMIUM_BIN"), args=["--no-sandbox", "--disable-dev-shm-usage"],
    )
    page = browser.new_page(viewport={"width": 390, "height": 844})
    errors = []
    page.on("pageerror", lambda error: errors.append(str(error)))
    page.goto(ORIGIN)
    page.get_by_role("button", name="Алина Ветрова").click()
    expect(page.get_by_role("heading", name="Ассистент", exact=True)).to_be_visible()
    backdrop = page.locator(".chat-backdrop")
    expect(backdrop).to_have_attribute("aria-hidden", "true")
    expect(backdrop).to_have_css("pointer-events", "none")
    page.emulate_media(reduced_motion="reduce")
    expect(backdrop.locator("canvas")).to_have_css("display", "none")
    page.set_viewport_size({"width": 2560, "height": 1080})
    main_area = page.locator("#main-content").bounding_box()
    backdrop_area = backdrop.bounding_box()
    assert (backdrop_area["x"], backdrop_area["width"]) == (main_area["x"], main_area["width"]), (backdrop_area, main_area)
    context = page.get_by_role("complementary", name="Контекст", exact=True)
    context_toggle = page.get_by_role("button", name="Контекст", exact=True)
    context_toggle.click()
    expect(context).to_be_visible()
    panel_area = context.bounding_box()
    assert panel_area["x"] + panel_area["width"] == main_area["x"] + main_area["width"], (panel_area, main_area)
    context.get_by_role("button", name="Закрыть контекст", exact=True).click()
    expect(context).to_have_count(0)
    page.set_viewport_size({"width": 390, "height": 844})
    page.emulate_media(reduced_motion="no-preference")
    composer = page.get_by_role("textbox", name="Вопрос ассистенту")
    expect(composer).to_have_value("")
    expect(composer).to_have_attribute("placeholder", "Попроси меня объяснить последние изменения")
    expect(composer).to_have_attribute("placeholder", "Попроси меня составить список задач по требованиям", timeout=8500)
    page.get_by_role("button", name="Справка", exact=True).click()
    page.get_by_role("button", name="Возможности ассистента", exact=True).click()
    profile = page.get_by_role("dialog", name="Возможности ассистента")
    expect(profile.get_by_text("Доступ к нему и к инструментам MCP — на чтение.", exact=False)).to_be_visible()
    profile.get_by_role("button", name="Закрыть").click()
    expect(context).to_have_count(0)
    context_toggle.click()
    expect(context.get_by_role("link", name="continuum-demo/polar-station", exact=True)).to_be_visible()
    context.get_by_role("button", name="Закрыть контекст", exact=True).press("Escape")
    expect(context).to_have_count(0)
    page.get_by_role("button", name="Черновик задачи", exact=True).click()
    report = "Портрет персонажа сбрасывается при загрузке."
    page.get_by_role("textbox", name="Описание задачи").fill(report)
    page.get_by_role("button", name="Подготовить", exact=True).click()
    draft = page.locator(".chat-draft")
    expect(draft.get_by_role("textbox", name="Описание", exact=True)).to_have_value(report)
    draft.get_by_role("textbox", name="Критерии проверки", exact=True).fill("После загрузки отображается прежний портрет.")
    assert page.evaluate("document.documentElement.scrollWidth === window.innerWidth")
    draft.get_by_role("button", name="Сохранить задачу").click()
    expect(page.get_by_role("link", name="Открыть задачу")).to_be_visible()
    expect(backdrop).to_have_attribute("data-filled", "true")

    page.get_by_role("button", name="Меню", exact=True).click()
    nav = page.get_by_role("navigation", name="Проект", exact=True)
    expect(nav.get_by_role("link")).to_have_count(4)
    page.get_by_role("button", name="Меню проекта", exact=True).click()
    page.get_by_role("link", name="Команда", exact=True).click()
    page.get_by_role("button", name="Пригласить", exact=True).click()
    dialog = page.get_by_role("dialog", name="Пригласить в проект")
    email = "test-invitation@example.test"
    dialog.get_by_label("Email").fill(email)
    dialog.get_by_role("button", name="Создать приглашение").click()
    page.get_by_role("dialog", name="Приглашение готово").get_by_role("button", name="Готово").click()
    page.get_by_role("button", name="Отозвать приглашение для " + email).click()
    page.get_by_role("dialog", name="Отозвать приглашение").get_by_role("button", name="Отозвать", exact=True).click()
    expect(page.get_by_text("Ожидающих приглашений нет.")).to_be_visible()
    page.get_by_role("button", name="Меню", exact=True).click()
    page.get_by_role("link", name="Обзор проекта", exact=True).click()
    page.get_by_role("link", name="Git", exact=True).click()
    with page.expect_response(lambda response: response.request.method == "POST" and response.url.endswith("/import")) as queued:
        page.get_by_role("button", name=re.compile(r"^(Импортировать историю|Обновить историю|Повторить импорт)$")).click()
    assert queued.value.status == 202
    owner = Client()
    me = owner.login("owner")
    if me["deepseek_available"]:
        project = next(project for workspace in me["workspaces"] for project in workspace["projects"] if project["key"] == "PLT")
        owner.call("/api/v1/projects/" + project["id"] + "/settings", "PATCH", {"ai_enabled": True}, 204)
        page.get_by_role("button", name="Меню", exact=True).click()
        page.get_by_role("link", name="Ассистент", exact=True).click()
        expect(page.get_by_role("button", name="Файл из GitHub", exact=True)).to_have_count(0)
        page.get_by_role("button", name="Добавить вложение", exact=True).click()
        page.get_by_role("button", name="Файл из GitHub", exact=True).click()
        expect(page.get_by_role("textbox", name="Путь к файлу", exact=True)).to_be_focused()
    assert not errors, errors
    print("PASS  mobile menus, chat context, draft review, invitation revocation and Git import")
    browser.close()
