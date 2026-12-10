# Prototype RTX Compatibility Mod

[English](README.md)

32-битный ASI-плагин для Prototype (2009), который адаптирует часть D3D9-рендеринга и данных движка для RTX Remix. Отдельная 64-битная программа `prototype_sky_reader.exe` читает режим неба runtime. Плагин, ASI-загрузчик, bridge, runtime и игра — разные компоненты.

В коде реализованы поиск сигнатур движка, перехваты D3D9, обработка камеры и света, режимы видимости, маршрутизация материалов и частиц и внутриигровое меню. Доступность и результат зависят от версий игры и runtime и от настроек; установка хука сама по себе не подтверждает работу функции в игре. `SyncNumos` есть в примере INI, но в текущем мосте солнца не реализован.

Актуальное описание устройства и настроек — в [указателе документации](docs/INDEX.ru.md):

- [Архитектура и жизненный цикл](docs/ARCHITECTURE.ru.md)
- [Рендеринг, ресурсы и ввод](docs/RENDERING.ru.md)
- [Движок и Remix API](docs/ENGINE_RUNTIME.ru.md)
- [Конфигурация и диагностика](docs/CONFIGURATION.ru.md)
- [Сборка и проверки](docs/DEVELOPMENT.ru.md)

`build.cmd` собирает плагин и helper и копирует результаты в каталоги сборки; в игру он их не устанавливает. Два шаблона INI в репозитории различаются — перед выбором см. описание конфигурации.

## Благодарности

- [hopelessnes5](https://github.com/hopelessnes5/) — PBR-материалы.
- [RTX Remix Plus](https://github.com/RemixProjGroup/dxvk-remix) — расширенный runtime и мост Remix API.
- [NVIDIA RTX Remix](https://github.com/NVIDIAGameWorks/rtx-remix) — платформа рендеринга и инструментарий.
- [PrototypeFix](https://www.nexusmods.com/prototype/mods/52), автор emoose — исправления игры и ASI-загрузчик.
- [MinHook](https://github.com/TsudaKageyu/minhook) — библиотека перехватов.

*Prototype* является товарным знаком Activision Publishing, Inc.
