"""Run with Playwright and Chromium against a fresh demo database."""
import os
import re
from pathlib import Path

from playwright.sync_api import expect, sync_playwright

origin = os.getenv("CONTINUUM_TEST_ORIGIN", "http://127.0.0.1:8080")
artifacts = os.getenv("CONTINUUM_TEST_SCREENSHOTS")


def capture(page, name):
    if artifacts:
        path = Path(artifacts) / (name + ".png")
        path.parent.mkdir(parents=True, exist_ok=True)
        page.screenshot(path=str(path), full_page=True)


with sync_playwright() as playwright:
    browser = playwright.chromium.launch(
        executable_path=os.getenv("CHROMIUM_BIN"), args=["--no-sandbox", "--disable-dev-shm-usage"],
    )
    page = browser.new_page(viewport={"width": 1430, "height": 970}, accept_downloads=True)
    errors = []
    page.on("pageerror", lambda error: errors.append(str(error)))
    page.goto(origin)
    page.get_by_role("button", name="Алина Ветрова").click()
    expect(page.get_by_role("heading", name="Ассистент", exact=True)).to_be_visible()
    page.get_by_role("link", name="Обзор проекта", exact=True).click()
    expect(page.get_by_role("heading", name="Полярная станция", exact=True)).to_be_visible()
    expect(page.get_by_role("region", name="Состояние GitHub")).to_be_visible()
    capture(page, "overview")
    page.get_by_role("button", name="Опубликовать v2").click()
    dialog = page.get_by_role("dialog")
    assert "12 игровых часов" in dialog.get_by_label("Содержимое").input_value()
    dialog.get_by_role("button", name="Опубликовать v2").click()
    expect(page.get_by_text("Смысл изменился")).to_be_visible(timeout=15000)
    expect(page.get_by_text("Перефразировано", exact=True)).to_be_visible()
    comparison = page.url.split("#documents/changes/")[1]
    page.goto(origin + "/#changes/" + comparison)
    expect(page.get_by_role("heading", name="Сверка требований", exact=True)).to_be_visible()
    capture(page, "comparison")
    build = page.locator("article").filter(has_text="Мгновенное строительство")
    build.get_by_role("button", name="Подтвердить").click()
    expect(build.get_by_text("Подтверждено", exact=True)).to_be_visible()
    build.get_by_role("link", name="PLT-021").click()
    expect(page.get_by_text("К пересмотру", exact=True)).to_be_visible()
    page.get_by_role("link", name="Открыть сверку", exact=True).click()
    expect(page.locator(".change-focused")).to_contain_text("Мгновенное строительство")
    destination = page.url
    member = browser.new_page(viewport={"width": 1200, "height": 800})
    member.goto(origin)
    member.get_by_role("button", name="Марк Левин").click()
    member.get_by_role("button", name="Уведомления", exact=True).click()
    member.get_by_role("button", name=re.compile("Задача требует пересмотра.*PLT-021")).click()
    expect(member.locator(".change-focused")).to_contain_text("Мгновенное строительство")
    assert member.url == destination
    member.close()
    page.locator(".change-focused").get_by_role("link", name="PLT-021").click()
    page.get_by_role("link", name="Пакеты контекста").click()
    expect(page.locator(".pack-preview").get_by_text("Устарел", exact=True)).to_be_visible()
    page.get_by_role("link", name="Обзор проекта", exact=True).click()
    page.get_by_role("link", name="Git", exact=True).click()
    page.get_by_role("button", name="Демо-push").click()
    expect(page.get_by_text("PLT-021 Добавить этапы монтажа модуля")).to_be_visible(timeout=15000)
    page.get_by_role("link", name="История веток", exact=True).click()
    page.get_by_label("Фильтр по ветке").fill("main")
    page.locator(".push-commits summary").click()
    expect(page.get_by_text("PLT-021 Добавить этапы монтажа модуля")).to_be_visible()
    page.goto(origin + "/#git/history")
    expect(page.get_by_role("heading", name="История веток", exact=True)).to_be_visible()
    page.get_by_role("link", name="Коммиты", exact=True).click()
    page.locator(".commit-row").get_by_role("link", name="PLT-021").click()
    page.get_by_role("link", name="Пакеты контекста").click()
    page.get_by_role("button", name="Собрать пакет").click()
    expect(page.locator(".pack-preview").get_by_text("Актуален", exact=True)).to_be_visible()
    expect(page.locator(".pack-body")).to_contain_text("12 игровых часов")
    expect(page.locator(".pack-body")).to_contain_text("aa9c81f7")
    with page.expect_download() as downloaded:
        page.get_by_role("link", name="JSON", exact=True).click()
    assert downloaded.value.suggested_filename.endswith(".json")
    capture(page, "context")
    page.set_viewport_size({"width": 390, "height": 844})
    assert page.evaluate("document.documentElement.scrollWidth === window.innerWidth")
    page.get_by_role("button", name="Меню", exact=True).click()
    expect(page.get_by_role("link", name="Документы", exact=True)).to_be_visible()
    capture(page, "mobile")
    assert not errors, errors
    print("PASS  Chromium review links from tasks and inbox, legacy hashes, Git, fresh export and mobile navigation")
    browser.close()
