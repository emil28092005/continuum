"""Verify the chat stream, context bank and single-field task dialog in Chromium."""
import os

from playwright.sync_api import expect, sync_playwright

from smoke import ORIGIN

with sync_playwright() as playwright:
    browser = playwright.chromium.launch(
        executable_path=os.getenv("CHROMIUM_BIN"), args=["--no-sandbox", "--disable-dev-shm-usage"],
    )
    page = browser.new_page(viewport={"width": 1200, "height": 840}, accept_downloads=True)
    errors = []
    page.on("pageerror", lambda error: errors.append(str(error)))
    page.goto(ORIGIN)
    page.get_by_role("button", name="Алина Ветрова").click()
    question = page.get_by_role("textbox", name="Вопрос ассистенту")
    expect(question).to_be_enabled()
    question.fill("Что хранится в notes.json?")
    page.get_by_role("button", name="Отправить", exact=True).click()
    turn = page.locator(".chat-turn").last
    expect(turn.locator(".answer-text[aria-live=off]")).not_to_be_empty(timeout=10000)
    sources = turn.locator("details.chat-sources")
    expect(sources.locator("summary").first).to_be_visible()
    assert sources.get_attribute("open") is None
    expect(sources.get_by_role("link", name="Открыть источник")).to_have_count(0)
    sources.locator("summary").first.click()
    sources.get_by_text("notes.json", exact=True).click()
    expect(sources.get_by_role("link", name="Открыть источник")).to_be_visible()
    page.get_by_role("button", name="Контекст", exact=True).click()
    rail = page.get_by_role("complementary", name="Контекст", exact=True)
    expect(rail.get_by_role("heading", name="Банк контекста")).to_be_visible()
    rail.get_by_role("link", name="notes.json", exact=True).click()
    dialog = page.get_by_role("dialog", name="notes.json")
    expect(dialog.get_by_text("aurora-banking-marker", exact=False)).to_be_visible()
    with page.expect_download() as download:
        dialog.get_by_role("link", name="Скачать", exact=True).click()
    assert download.value.suggested_filename == "notes.json"
    dialog.get_by_role("button", name="Закрыть", exact=True).click()

    page.get_by_role("link", name="Задачи", exact=True).click()
    page.get_by_role("button", name="Новая задача", exact=True).click()
    form = page.get_by_role("dialog", name="Новая задача")
    expect(form.get_by_role("textbox")).to_have_count(1)
    expect(form.get_by_role("combobox")).to_have_count(0)
    form.get_by_role("textbox", name="Текст задачи", exact=True).fill("Проверить сохранения\n\nСохранить старый слот.\nЗагрузить сцену.")
    form.get_by_role("button", name="Создать задачу", exact=True).click()
    expect(page.get_by_role("heading", name="Проверить сохранения", exact=True)).to_be_visible()
    expect(page.get_by_role("textbox", name="Описание", exact=True)).to_have_value("Сохранить старый слот.\nЗагрузить сцену.")
    assert not errors, errors
    browser.close()
    print("PASS  browser streaming, collapsed sources, bank download and single-field task creation")
