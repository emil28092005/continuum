# Как повторить проверку

В локальных сценариях используйте отдельную PostgreSQL с чистой базой. API и worker должны работать с одной строкой подключения.

```bash
export DATABASE_URL=postgresql://continuum:your-local-password@127.0.0.1:5432/continuum
export APP_BASE_URL=http://127.0.0.1:8080
export CONTINUUM_DEMO=true
export CONTINUUM_SEED_SAMPLE=true

npm --prefix web ci
npm --prefix web run build
cargo build --locked
```

В двух терминалах с теми же переменными запустите `target/debug/continuum serve` и `target/debug/continuum worker`. После ответа `204` у `/health/ready` выполните `python3 tests/smoke.py`. Для браузерной проверки используйте новую базу и Python Playwright с Chromium. Сценарий примера запускается командой `python3 tests/browser.py`. Для проверки чистого старта задайте `CONTINUUM_SEED_SAMPLE=false` и выполните `python3 tests/onboarding_browser.py`. При необходимости задайте `CHROMIUM_BIN` с путём к браузеру.

Для проверки интеграций локальный сервер воспроизводит discovery, JWKS, OIDC Authorization Code + PKCE, а также JSON API DeepSeek. Установите `PyJWT` и `cryptography` для локального теста. Перед запуском приложения и worker задайте тестовые переменные.

```bash
export OIDC_ISSUER=http://127.0.0.1:8083
export OIDC_CLIENT_SECRET=fixture-client-secret
export OIDC_BOOTSTRAP_EMAIL=reviewer@example.test
export DEEPSEEK_ENDPOINT=http://127.0.0.1:8083/chat/completions
export DEEPSEEK_API_KEY=fixture-key
export DEEPSEEK_MODEL=fixture-model
```

Запустите `python3 tests/provider_fixture.py` вместе с API и worker, затем выполните `python3 tests/providers_smoke.py` на новой базе. Тест проверит вход, запрет внешней обработки по умолчанию, восстановление после ответа 429 и повтор при цитате, которой нет в документе.

## Результаты проверки

| Проверка | Результат |
|---|---|
| Rust и TypeScript | 6 модульных тестов, Clippy и сборка frontend прошли |
| Сквозной API на PostgreSQL 17 | Проверены роли, изоляция, CSRF, одноразовое приглашение, идемпотентность, ревью, уведомление, подписанный webhook и экспорт |
| Chromium | Пройден сценарий от публикации v2 до скачивания нового пакета. Проверены состояние старого пакета и навигация при ширине 390 px |
| Перезапуск | После остановки и повторного запуска PostgreSQL, API и worker восстановились версии, задача с отметкой, Git-коммит и оба пакета |
| Восстановление очереди | Тест с истёкшим lease прошёл. Второй worker получил другое значение lease token, запись результата первого отклонена |
| Клиенты интеграций | Локальные имитации OIDC и DeepSeek. В сценарии проверены PKCE, проверка JWT, отказ внешнего вызова при выключенной политике, ответ 429 и повтор при выдуманной цитате |
| Compose | Конфигурация проверена с Compose CLI. Функциональные тесты запускались напрямую с PostgreSQL, для контейнерной сборки нужен Docker daemon |

Тест восстановления lease запускается командой `cargo test --locked reclaimed_lease_rejects_late_result -- --ignored` на выделенной чистой базе с `CONTINUUM_DEMO=true`.

Публичный стенд, GitHub-репозиторий и запись выступления нужны для отправки задания. В этом комплекте подготовлены исходники, Compose-конфигурация и сценарий выступления. Подключение реального IdP и ключа DeepSeek проверяется на целевом стенде.

## Интерфейс с ассистентом

В Chromium проверены пустой старт с чатом, обучение, ввод ссылки GitHub, публикация требований обычным текстом и навигация на ширине 390 px. Сценарий с двумя версиями, ревью и пакетом контекста также прошёл в тёмной теме.

`tests/assistant_smoke.py` запускается с локальным `tests/provider_fixture.py` и `CONTINUUM_SEED_SAMPLE=false`. Проверены изоляция проекта, запрет внешней обработки до включения DeepSeek, цитаты из источника, MCP-токен только для чтения и отзыв токена. Чтение каталогов и файла GitHub с продолжением проверено на синтетическом репозитории. Рабочие учётные данные внешних провайдеров для проверок не использовались.

На отдельной чистой базе с `CONTINUUM_SEED_SAMPLE=true`, тем же провайдером и `GITHUB_TEST_API_BASE=http://127.0.0.1:8089/` запустите `python3 tests/source_index.py`. Сценарий проверяет поиск MCP в рабочей ветке, чтение диапазона строк по SHA после обновления индекса, чтение двух версий из банка контекста, изменения веток и проверку доступа к проекту. `tests/assistant_smoke.py` также проверяет курсор, пагинацию и параллельные изменения задач.

## Ветки и приглашения

`tests/git_branches.py` и `tests/project_invites.py` запускаются с `CONTINUUM_SEED_SAMPLE=true`. Они проверяют подписанные push в несколько веток, создание и удаление веток, force push, чтение коммитов по страницам, повторную доставку, привязку ссылки к email, однократное принятие при одновременных запросах, доступ к выбранному проекту и отзыв MCP-токена.

`tests/invitation_browser.py` также требует Chromium и локальный OIDC из `tests/provider_fixture.py`. Задайте `OIDC_BOOTSTRAP_EMAIL=bootstrap@example.test`, чтобы проверяемый аккаунт входил впервые именно по приглашению. Проверка охватывает создание и копирование ссылки на ширине 390 px, отклонение другого email и открытие чата приглашённого проекта после входа.

## Первичный импорт и черновики

С `CONTINUUM_SEED_SAMPLE=true` и `GITHUB_TEST_API_BASE=http://127.0.0.1:8089/` выполните `python3 tests/git_import.py`. Тест поднимает локальный GitHub API и проверяет импорт при подключении, пагинацию, повторный импорт без дубликатов, диагностику webhook и сохранение более свежего push во время импорта.

`python3 tests/chat_drafts.py` использует локальный DeepSeek из `tests/provider_fixture.py`. Тест проверяет права доступа к черновикам, уточнение с сохранением контекста, явное создание задачи и ответы о возможностях ассистента. `python3 tests/chat_team_browser.py` проверяет смену подсказок в пустом поле, сохранение черновика и отзыв ссылки через интерфейс на ширине 390 px.
