"""Check the first-run browser flow on a clean local instance."""
import os

from playwright.sync_api import expect, sync_playwright

origin = os.getenv("CONTINUUM_TEST_ORIGIN", "http://127.0.0.1:8080")

with sync_playwright() as playwright:
    browser = playwright.chromium.launch(
        executable_path=os.getenv("CHROMIUM_BIN"), args=["--no-sandbox", "--disable-dev-shm-usage"],
    )
    page = browser.new_page(viewport={"width": 1400, "height": 900})
    errors = []
    page.on("pageerror", lambda error: errors.append(str(error)))
    page.goto(origin)
    page.get_by_role("button", name="Начать работу").click()
    expect(page.get_by_role("heading", name="Ассистент", exact=True)).to_be_visible()
    expect(page.get_by_role("heading", name="Подключите проект GitHub")).to_be_visible()
    assert page.get_by_text("Полярная станция", exact=True).count() == 0
    assert page.evaluate("getComputedStyle(document.documentElement).colorScheme") == "dark"
    page.get_by_role("link", name="Начать настройку").click()
    step = page.locator(".guide-current-panel")
    expect(step.get_by_role("heading", name="Создайте пространство")).to_be_visible()
    chooser = page.get_by_role("combobox", name="Проект", exact=True)
    chooser.select_option(label="Новое пространство")
    modal = page.get_by_role("dialog")
    modal.get_by_label("Название").fill("Проверка обучения")
    modal.get_by_role("button", name="Создать", exact=True).click()
    expect(step.get_by_role("heading", name="Создайте первый проект")).to_be_visible()
    chooser.select_option(label="Новый проект")
    modal.get_by_label("Название").fill("Проект для проверки")
    modal.get_by_label("Ключ проекта").fill("TEST")
    modal.get_by_role("button", name="Создать", exact=True).click()
    expect(step.get_by_role("heading", name="Подключите репозиторий")).to_be_visible()
    step.get_by_role("link", name="Подключить GitHub").click()
    page.get_by_role("button", name="Репозиторий", exact=True).click()
    modal.get_by_label("Репозиторий").fill("https://github.com/continuum-test/example")
    expect(modal.get_by_label("Отслеживать")).to_have_value("all")
    modal.get_by_role("button", name="Подключить", exact=True).click()
    expect(page.get_by_role("dialog", name="Настройки webhook GitHub")).to_be_visible()
    modal.get_by_role("button", name="Готово", exact=True).click()
    page.get_by_role("button", name="Справка", exact=True).click()
    page.get_by_role("link", name="Обучение", exact=True).click()
    expect(step.get_by_role("heading", name="Опубликуйте требования")).to_be_visible()
    step.get_by_role("button", name="Новый документ").click()
    modal.get_by_label("Название").fill("Монтаж")
    modal.get_by_label("Содержимое").fill("Монтаж занимает один день. Для работы нужен один рабочий.")
    modal.get_by_role("button", name="Опубликовать v1").click()
    expect(step.get_by_role("heading", name="Создайте задачу")).to_be_visible()
    page.get_by_role("link", name="К ассистенту", exact=True).click()
    expect(page.get_by_role("link", name="Продолжить настройку", exact=True)).to_have_count(0)
    expect(page.get_by_role("link", name="continuum-test/example", exact=True)).to_have_count(0)
    page.get_by_role("button", name="Контекст", exact=True).click()
    expect(page.get_by_role("link", name="continuum-test/example", exact=True)).to_be_visible()
    expect(page.get_by_role("link", name="Монтаж", exact=True)).to_be_visible()
    page.get_by_role("button", name="Закрыть контекст", exact=True).click()
    page.set_viewport_size({"width": 390, "height": 844})
    assert page.evaluate("document.documentElement.scrollWidth === window.innerWidth")
    page.get_by_role("button", name="Меню", exact=True).click()
    expect(page.get_by_role("link", name="Задачи", exact=True)).to_be_visible()
    assert not errors, errors
    print("PASS  project chooser creation, first-run guide, Git tab, text publication and lazy chat context")
    browser.close()
