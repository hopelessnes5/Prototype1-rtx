# Runtime engine hooks и Remix API

Этот документ описывает поведение, которое видно в текущем исходном дереве `Prototype1-rtx`. Ссылки ведут на исходники и настройки, а не подтверждают состояние установленной игры, конкретного DLL или результата рендеринга. Статусы «поддерживается» ниже означают, что соответствующая логика реализована в исходниках. Игровое поведение отдельно не проверялось.

## Сводка

Плагин находит хуки в `prototypeenginef.dll` сканированием сигнатур, извлекает основную камеру и данные `LightingManager`, управляет частью engine visibility, наблюдает параметры оригинального неба через D3D9 и передаёт камеру, источники света и атмосферу через Remix API. Отдельный x64 helper читает `skyMode` в процессе Remix runtime и передаёт снимок x86 плагину.

`[Sun] SyncNumos` присутствует в INI, но чтения или применения этой опции в реализации `sun_bridge` нет. В частности, код не меняет игровые углы солнца и не отключает игровой time cycle через эту настройку. Это неподдерживаемый ключ, а не работающая функция.

## Сигнатуры и установка engine-хуков

В [`hook_patterns.rs`](../crates/prototype_rtx/src/engine/hook_patterns.rs) заданы 13 шаблонов для входов функций и инструкций `CALL`. `??` маскирует смещения относительных вызовов и адреса, зависящие от загрузки. Есть варианты байтов для двух известных сборок движка. [`pattern_scan.rs`](../crates/prototype_rtx/src/engine/pattern_scan.rs) просматривает исполняемые секции модуля и принимает только единственное совпадение; неоднозначное или отсутствующее совпадение не даёт адреса.

[`identity.rs`](../crates/prototype_rtx/src/engine/identity.rs) связывает результаты сканирования с ролями: основной renderer camera, frustum worker, occlusion/sphere tests, call sites подготовки света, создание обычной и combined visibility, сбор frame lights. Перед установкой visibility-хуков проверяются пять относительных `CALL`: их вычисленные цели должны совпасть с найденными функциями. Камера и сбор света разрешаются независимо от полного набора visibility-хуков. Не найденный адрес оставляет соответствующий путь неактивным; сигнатуры не подменяются безусловными RVA.

В [`seh_guard.c`](../crates/prototype_rtx/csrc/seh_guard.c) C-трамплины сохраняют x86 ABI для `__thiscall`: принимают `ECX=this`, учитывают `EDX`, захватывают `_ReturnAddress()` и вызывают Rust-обработчик. SEH используется вокруг чувствительных чтений памяти. Это защита реализации от отдельных ошибочных чтений, но не гарантия отсутствия сбоев во всех версиях движка.

### Границы совместимости

В исходной документации [`ENGINE_NOTES.md`](ENGINE_NOTES.md) приведены SHA-256 и RVA двух эталонных сборок `prototypeenginef.dll` (18E4 и D331). Эти данные полезны для идентификации эталонов, но наличие matching hash в текущей установленной игре здесь не проверялось. Иные версии зависят от совпадения сигнатур и проверок вызовов. Будущие изменения кода игры могут привести к отсутствию или неоднозначности совпадений; тогда соответствующие хуки не должны считаться установленными.

## Камера движка и камера Remix

[`main_camera.rs`](../crates/prototype_rtx/src/engine/main_camera.rs) перехватывает `render_main_view`. Из контекста renderer выбирается camera/view data, проверяется валидность, затем из матрицы View и projection извлекаются параметры основной перспективной камеры и положение глаза. Извлечённый глаз публикуется для visibility worker-потоков. Конкретные offsets и предположения о матрице описаны рядом с кодом; они относятся к проверенным в разработке layout, но не доказывают соответствие неизвестному бинарному варианту.

[`api_camera.rs`](../crates/prototype_rtx/src/bridge/api_camera.rs) передаёт камеру через `SetupCamera` при включённом `ApiCameraEnabled`. Отдельный detector discontinuity может отметить camera cut и сбросить историю Remix при включённом `ApiCameraCutEnabled`. INI-пороги: `ApiCameraCutTeleportMeters`, `ApiCameraCutAngleDegrees`, `ApiCameraCutFovDeltaDegrees`, `ApiCameraCutMenuIdleFrames` в [`prototype_rtx.ini`](../configs/prototype_rtx.ini). Сам факт вызова API не подтверждает, что runtime принял изображение камеры или что результат виден в игре.

## Visibility и Smart360

Хуки visibility размещены в [`visibility.rs`](../crates/prototype_rtx/src/engine/visibility.rs). В штатном режиме игра ограничивает списки фрустумом и occlusion. Путь Smart360 отбирает дополнительные объекты за основной камерой в рамках критериев политики [`visibility_policy.rs`](../crates/prototype_rtx/src/policy/visibility_policy.rs), сохраняя обычный основной фрустум. Конфигурация передаётся в `configure_smart360`; sun-aware выбор использует последнее опубликованное направление солнца, если оно доступно. Отдельно предусмотрены сохранение отражений, источников света и emissive объектов, ограничения дальности/размера и обработка offscreen depth/частиц.

В [`prototype_rtx.ini`](../configs/prototype_rtx.ini) заданы `Visibility.Mode=4`, `Smart360Enabled=1`, дальности 40/150/350 м, пороги радиуса 0.45/2/7.5/20 м, гистерезис 0.15 и флаги `Smart360SunAware`, `Smart360PreserveReflections`, `Smart360PreserveLights`, `Smart360PreserveEmissives`, `Smart360OffscreenDepthSkip`, `Smart360CullRearParticles`. Это значения файла по умолчанию, которые могут быть переопределены конфигурацией или игровым меню. Режимы и число дополнительно выбранных объектов зависят от сцены и текущего eye position; сохранение 100% основной frustum здесь не подтверждалось визуальным запуском игры.

## Engine lights и прямые источники Remix

[`lights.rs`](../crates/prototype_rtx/src/engine/lights.rs) перехватывает `LightingManager::CollectFrameLights`. После оригинального вызова он читает списки света из manager и поля `pure3d::Light`: type, enabled, RGB, intensity, мировые position/forward/up/right, attenuation range и cone angles. Чтения защищены проверками/SEH и фильтрацией значений. Layout описан в комментариях исходника и в [`ENGINE_NOTES.md`](ENGINE_NOTES.md); offsets зависят от совместимости layout с конкретной сборкой.

[`api_lights.rs`](../crates/prototype_rtx/src/bridge/api_lights.rs) выбирает снимок света кадра и создаёт/обновляет/удаляет Remix light handles через `CreateLight`, `DrawLightInstance` и `DestroyLight`. Решения по отбору/идентификации и приоритетам находятся в [`api_lights_policy.rs`](../crates/prototype_rtx/src/policy/api_lights_policy.rs). Настройки `ApiLightsMaxCount`, радиусы, intensity/color scales и опциональное подавление native additive light pass задаются в [`prototype_rtx.ini`](../configs/prototype_rtx.ini). Конфигурация по умолчанию включает API lights; это не доказывает, что в конкретном кадре были найдены пригодные engine lights или что они видны в трассируемой сцене.

## Солнце и sky-mode

[`sun_bridge.rs`](../crates/prototype_rtx/src/bridge/sun_bridge.rs) извлекает параметры оригинального sky sun из известных shader constants при D3D9 draw через `observe_sky_sun`, преобразует их в pose и radiance, затем публикует последнее значение для visibility и atmosphere. `update_sun_bridge` читает подтверждённый `skyMode` от helper. При достоверном Numos mode код при определённых условиях отключает управляемый плагином fallback, чтобы не добавлять второй источник; при оригинальном небе fallback управляется соответствующей настройкой. Неизвестный или устаревший helper snapshot не считается достоверным режимом.

Параметры, которые реально читаются парсером `configure_sun_bridge`: `Enabled`, `EnableFallbackLight` и `RadianceScale`. Они присутствуют в `[Sun]` файла [`prototype_rtx.ini`](../configs/prototype_rtx.ini). `SyncNumos=1` там также записан, но в функции конфигурации и остальном `sun_bridge.rs` этот ключ не читается. В исходниках нет реализации синхронизации углов Numos или остановки его временного цикла. Поэтому комментарий INI о том, что «plugin drives sun angles and disables its time cycle», не соответствует текущей реализации и не должен использоваться как описание фактического поведения.

## Sky-reader helper и протокол

32-битный ASI не может напрямую читать адреса 64-битного Remix server. [`sky_reader`](../crates/sky_reader/src/main.rs) — отдельный x64 процесс, который находит и читает `RtxOptions::skyMode` в процессе `NvRemixBridge.exe`. Для известных Remix Plus v1/v2.0.0 используются отдельные ожидаемые адреса/проверки; для будущих v2.x есть read-only PE/AOB fallback. Протокол и проверка свежести snapshot реализованы в [`sky_reader_protocol.rs`](../crates/prototype_rtx/src/policy/sky_reader_protocol.rs), а чтение общей памяти со стороны ASI — в [`sky_reader_client.rs`](../crates/prototype_rtx/src/bridge/sky_reader_client.rs).

Helper читает состояние процесса; он не управляет sky-mode. Его RVA и AOB-сканирование являются предположениями реализации для конкретных версий runtime, а не проверкой всех сборок Remix. Запуск helper, успешное чтение на целевой машине и корректное определение Original/NUMOS sky в игре отдельно не проверялись.

## Remix API

[`remix_api_client.rs`](../crates/prototype_rtx/src/bridge/remix_api_client.rs) находит `remixapi_InitializeLibrary`, инициализирует интерфейс и проверяет доступные capabilities. Обёртки API возвращают результат вызовов и учитывают ошибки. Вызов функции или наличие символа не доказывает корректность кадра на стороне renderer.

Текущие категории конфигурации в [`remix_api_policy.rs`](../crates/prototype_rtx/src/policy/remix_api_policy.rs) и [`prototype_rtx.ini`](../configs/prototype_rtx.ini):

- `ApiCameraEnabled` и `ApiCameraCutEnabled` — camera setup и сигналы discontinuity.
- `ApiLightsEnabled` — engine light handles.
- `ApiAtmosphereEnabled` — fog transmittance, color grade и игровые значения.
- `ApiWaterEnabled` и `ApiStaticWorldEnabled` имеют reserved/phase-2 статус и по умолчанию отключены; наличие ключей не означает реализованную подачу воды или статической геометрии.

[`api_atmosphere.rs`](../crates/prototype_rtx/src/bridge/api_atmosphere.rs) формирует обновления из состояния мира, fog и текущего наблюдаемого солнца. Политика [`remix_api_policy.rs`](../crates/prototype_rtx/src/policy/remix_api_policy.rs) посылает `__proto.in_world`, `__proto.sun_elevation`, `__proto.fog_density`, вычисляет цветовой баланс и ограничивает настройку volumetric transmittance оригинальным sky mode. Для Numos fog override не отправляется. Это синхронизация данных/параметров API, не управление игровым циклом солнца.

## Что подтверждено и что остаётся открытым

Подтверждены чтением исходников: существование описанных функций/парсеров, условия включения, сигнатурный сканер, проверки call targets, структура передачи sky snapshot и ветвления policy. Инструкции и комментарии в коде также описывают известные engine layouts и версии runtime.

Не подтверждены этим документом: соответствие текущих игровых DLL эталонам; фактическая установка каждого detour в работающем процессе; успешный запуск sky-reader на целевой машине; видимость Remix camera/lights/fog/sun; корректность Smart360 в реальных игровых сценах; отсутствие регрессий производительности. Для этого нужны актуальные логи/сборка и проверка в игре. Ключ `SyncNumos` явно не реализован.
