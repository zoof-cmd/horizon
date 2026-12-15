# Как чинить в Horizon то, что работает не как в ванилле (форк zoof-cmd/horizon)

Короткая памятка для форка. Подробности: `AGENTS.md` (карта кода), `CONTRIBUTING.md` (правила),
`.claude/skills/vanilla-parity/SKILL.md` (порядок работы), `docs/parity-workflow.md`, `docs/port-ledger.md`.

## Главное правило

Ванилла 26.3 — это спецификация. Не придумываешь поведение заново, а **переводишь метод Mojang на Rust**:
тот же порядок действий, те же константы, те же вызовы рандома в том же порядке (`horizon_core::random`),
`Math` через `horizon_core::jmath`. Над функцией — строка, какой метод ванилы она повторяет:
`` /// `MushroomCow.readAdditionalSaveData`: ... ``.

Нельзя коммитить файлы Mojang: jar-ы, ассеты, декомпилированный код, `.local/`. Это проверяет
`tools/check_public_tree.py`; включи хук один раз: `git config core.hooksPath .githooks`.

## Где работать

- **ПК (`desktop`)** — основная машина: x86_64, 16 потоков. `horizon-client` собирается тяжело, на aarch64-сервере
  cargo нет вообще.
- Rust, Python и JDK — из флейка форка: `nix develop` в корне репозитория. Нужны Rust stable, Python 3.11+, JDK 25,
  заголовки ALSA и udev.
- Если компилировать локально не хочется: запушь ветку и запусти проверку в GitHub Actions.

## Разовая подготовка (данные ванилы, только локально, в `.local/`)

```sh
git clone git@github.com:zoof-cmd/horizon.git && cd horizon && nix develop
git config core.hooksPath .githooks
# server.jar 26.3 — с сайта Mojang; клиент 26.3 должен быть уже скачан лаунчером
python3 tools/lab.py prepare --server-jar ~/Загрузки/server.jar   # сверяет jar-ы с research-lock.json
python3 tools/lab.py decompile          # исходники ванилы: .local/minecraft/26.3/sources/{client,server}/
python3 tools/port_ledger.py build      # карта «метод ванилы -> функция Rust», ~20 с; заново после pull
cargo run --release -p horizon-prepare -- --prepare --server-jar ~/Загрузки/server.jar   # ресурсы для игры
```

## Цикл исправления

1. **Сначала проверь апстрим.** Возможно, баг уже починен в `horizon-rust/horizon`: поищи issue и PR.
   Если починен, просто подтяни изменения апстрима в наш `main`.
2. **Найди код по описанию, а не грепом:**
   ```sh
   python3 tools/port_ledger.py issue "лодка не берёт второго игрока"   # ранжирует классы ванилы и их Rust-код
   python3 tools/port_ledger.py where AbstractBoat.canAddPassenger              # где портировано, кто вызывает, известные дыры
   python3 tools/port_ledger.py class AbstractBoat                            # все методы класса: где, или missing
   python3 tools/port_ledger.py what crates/horizon-client/src/game/network/lan_vehicles.rs:229
   ```
   Примерно 1 строка карты из 12 неверна: всегда читай сам метод ванилы и функцию Rust.
3. **Прочитай ванилу:** `.local/minecraft/26.3/sources/...`. Для вызовов через лямбды и всех перегрузок:
   `python3 tools/rea_vanilla.py method net.minecraft.world.entity.vehicle.AbstractBoat canAddPassenger`.
4. **Чини там, где играет игрок.** Одиночная игра — это клиент встроенного сервера. Поэтому серверная логика
   (`game/lan*.rs`, `src/lan/`, `world/levels.rs`) чинится сразу для одиночной игры, LAN и выделенного сервера.
   То, что видит только клиент (частицы, локальные звуки, анимация руки), лежит в `game/network/remote/`.
   Таблица «подсистема → файлы» — в `AGENTS.md`, раздел «horizon-client: where things live».
5. **По ходу работы проверяй дёшево:** `cargo check -p <крейт>`. Не делай clippy или build всей игры после каждой
   правки. Тесты и сборка `horizon-client` на ПК (16 ГБ) при настройках по умолчанию (`-Zthreads=8`) падают по
   памяти (SIGKILL). Запускай так: `CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 RUSTFLAGS="-Zthreads=1 -Cdebuginfo=0"`.
   Тестам с `with_guests` нужен `HORIZON_TEST_RESOURCES=<подготовленные ресурсы>`; помеченные
   `#[ignore = "daily"]` запускаются с `-- --ignored`.
6. **Докажи, что совпадает с ванилой.** Для этого есть **harness**:
   - `tools/test_<имя>_parity.py`;
   - Java-оракул `mods/horizon/src/test/java/dev/horizonlab/parity/Vanilla*Oracle.java` гоняет настоящий jar 26.3;
   - Rust-проба `crates/<крейт>/examples/<имя>_probe.rs`;
   - результаты обеих сторон сравниваются как JSON.

   Если harness на эту механику уже есть, расширь его; если нет, скопируй соседний. Запуск:
   ```sh
   python3 tools/parity.py --changed origin/main   # всё, что задевает ветка
   python3 tools/parity.py boat_rider              # конкретные
   ```
7. **Проверь в игре:**
   ```sh
   cargo build --profile fast -p horizon-game
   cargo run --profile fast -p horizon-game -- --resources .local/horizon-client/26.3 --world T
   python3 tools/lan_e2e.py --check <имя>          # две игры по LAN (для мультиплеера)
   ```
   Игру запускай с временными `HORIZON_HOME`, `XDG_DATA_HOME` и `XDG_CONFIG_HOME` (`mktemp -d`), чтобы не трогать
   настоящие миры.
8. **Финальная самопроверка** (rustfmt, clippy, тесты задетых крейтов): `python3 tools/pr_ready.py --base origin/main`.

## Как исправление попадает в лаунчер

1. Коммит в `main` форка (изменения в `crates/`, `mods/`, `tools/` и т. п.) запускает workflow `zoof-release.yml`.
   Он собирает релиз `nightly-<дата>-<sha>`: игру под Linux и Windows, SDK для нативных модов, `SHA256SUMS`.
   Изменения только в `docs/` релиз не запускают.
2. Проверка в Zoof Launcher:
   - либо поставь канал `HorizonChannel = nightly` в настройках лаунчера;
   - либо закрепи тег `nightly-…` версией компонента `rs.horizon` в экземпляре.

   Лаунчер сам скачает сборку и подготовит ресурсы.
3. После настоящего запуска переведи сборку в Stable: workflow «zoof promote stable» (`zoof-promote-stable.yml`)
   с тегом `nightly-…`.

## Чего не делать

- Не переходить на другую версию Minecraft: только 26.3.
- Не копировать «медленные пути» ванилы ради точности. Ускорения допустимы там, где игрок не заметит разницы
  (`CONTRIBUTING.md`, «When it doesn't have to be 1:1»).
- Не удалять harness-ы и тесты, которые фиксируют поведение ванилы: это и есть спецификация.
- Видимые игроку строки — только через ключи перевода (`Text::tr`, `lang::get`).
