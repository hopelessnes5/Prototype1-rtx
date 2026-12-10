# Сборка, тесты и диагностика разработки

Документ относится к текущему Rust workspace; [старый CMake-гайд](GUIDE.md) описывает другой этап проекта. Команды выполняются из корня репозитория Windows. Результаты тестов подтверждают только соответствующие сценарии, а не стабильность игры.

## Зависимости и артефакты

- Rust и MSVC с целями `i686-pc-windows-msvc` и `x86_64-pc-windows-msvc`.
- Исходники MinHook в `deps/minhook` и C-компилятор MSVC. [build.rs](../crates/prototype_rtx/build.rs) компилирует MinHook и локальный `csrc/seh_guard.c`.
- DirectX SDK с `Lib/x86/d3dx9.lib`: по умолчанию используется путь June 2010 SDK, его можно переопределить переменной `DXSDK_DIR`.

`prototype_rtx` собирается только для x86; Cargo создаёт `target/i686-pc-windows-msvc/release/prototype_rtx.dll`. Это DLL, которую при упаковке копируют как `build-x86/prototype_rtx.asi`. Helper — `target/x86_64-pc-windows-msvc/release/prototype_sky_reader.exe`, копия для поставки — `build-x64/prototype_sky_reader.exe`. Наличие строки «static CRT» в выводе `build.cmd` само по себе не подтверждает конфигурацию линковки; её нужно проверять в используемом окружении сборки.

## Сценарий проекта

[`build.cmd`](../build.cmd) последовательно собирает ASI, запускает интеграционный тест `unit_tests`, по умолчанию запускает D3D9 `device_tests`, собирает и тестирует helper, затем копирует ASI, PDB и helper в `build-x86` и `build-x64`. `build.cmd --skip-device-tests` пропускает аппаратные тесты. Переменная `RTX_CARGO_OFFLINE` добавляет `--offline` к Cargo; зависимости должны уже быть в кэше.

Сценарий не устанавливает артефакты в игру. Аппаратный D3D9-тест требует доступного устройства и может не пройти в ограниченном окружении, даже если код компилируется. При необходимости ограничить нагрузку Cargo используйте `-j 1` в ручных командах.

## Ручные команды

```powershell
cargo build --locked --release -j 1 -p prototype_rtx --target i686-pc-windows-msvc
cargo test --locked -j 1 -p prototype_rtx --target i686-pc-windows-msvc --lib -- --test-threads=1
cargo test --locked -j 1 -p prototype_rtx --target i686-pc-windows-msvc --test unit_tests -- --test-threads=1
cargo build --locked --release -j 1 -p prototype_sky_reader --target x86_64-pc-windows-msvc
cargo test --locked -j 1 -p prototype_sky_reader --target x86_64-pc-windows-msvc
```

`--lib` запускает внутренние тесты Rust-модулей; это отдельный набор от `--test unit_tests`. Для сборки без сети добавьте `--offline`, если зависимости уже доступны. Набор `device_tests` и испытания на настоящей DLL движка требуют подходящего окружения; перед запуском читайте конкретный тест в [crates/prototype_rtx/tests](../crates/prototype_rtx/tests/).

## Диагностика

Журнал плагина — `prototype_rtx.log` рядом с исполняемым файлом игры; `lib.rs` выводит этапы и статусы установки хуков. Для диагностики кадра нужны также сообщения о фактических вызовах и при необходимости логи bridge/runtime, соответствующие установленному варианту. Не приравнивайте `OK` установки хука, успешное подключение API или прохождение unit-теста к видимому изображению или проверенной работе Alt-Tab.

Переменные окружения, логи и результаты конкретных старых запусков описаны также в [историческом аудите](HOOK_AUDIT.ru.md); его выводы ограничены тем запуском.
