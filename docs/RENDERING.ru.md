# Рендеринг, ресурсы и ввод

Этот документ описывает путь кадрового рендера в текущем исходном коде Prototype RTX. Установка MinHook или вызов D3D9 callback подтверждают только локальный этап; сами по себе они не подтверждают, что Remix принял камеру, геометрию или свет. Для runtime-подтверждения нужны соответствующие HIT/диагностика и наблюдение результата в игре.

## Запуск и получение D3D9 device

`DllMain` запускает отдельный поток инициализации. Поток инициализирует MinHook, ждёт `d3d9.dll` и ставит перехват экспорта `Direct3DCreate9`, затем перехватывает слот 16 `IDirect3D9::CreateDevice`. Для раннего перехвата слот временно получают через пробную фабрику, созданную оригинальным экспортом. После этого поток ожидает `prototypeenginef.dll`, разрешает layout и отдельно пытается установить хуки камеры основного вида, видимости и сбора света (`crates/prototype_rtx/src/lib.rs:328-394`).

При успешном `CreateDevice` детур вызывает подходящий trampoline, проверяет HRESULT и выходной указатель, затем передаёт устройство в `on_device_created`. Trampolines сопоставляются по адресу функции в vtable фабрики, а не через один общий указатель (`lib.rs:196-243,269-288`). Установка device hooks защищена от повторного входа mutex-попыткой (`lib.rs:134-149`).

Есть отдельное восстановление устройства из ячейки движка: world-render detour вызывает `recover_device_on_world_render`, который читает указатель с SEH-защитой и проверяет executable-адреса выбранных vtable методов. Повторная попытка для того же устройства ограничена интервалом в секунду (`lib.rs:151-194`). Это дополнительный путь захвата, а не гарантия восстановления при любом позднем подключении.

## Кадровый цикл D3D9

На активном устройстве устанавливаются шесть основных методов: `Reset` (16), `DrawPrimitive` (81), `DrawIndexedPrimitive` (82), `DrawPrimitiveUP` (83), `DrawIndexedPrimitiveUP` (84) и `Present` (17). Адреса проверяются на нулевые и повторяющиеся значения; сначала создаются все хуки, затем они включаются. Ошибка CREATE удаляет уже созданные хуки, а ошибка ENABLE оставляет возможность повторить установку для того же набора адресов (`crates/prototype_rtx/src/bridge/hooks.rs:1656-1715,1825-1858`).

`hooked_present` пропускает чужие устройства напрямую к оригинальному Present. Для активного устройства он выполняет cursor confinement, сериализует работу через `submission_order`, рисует overlay, начинает обработку кадра и вызывает оригинальный Present. Если Present возвращает `D3DERR_DEVICELOST`, плагин помечает устройство suspended; до Reset его Present сразу передаётся оригиналу без работы плагина (`crates/prototype_rtx/src/lib.rs:91-132`). `on_frame_begin` сбрасывает/обновляет покадровые состояния, API-камеру и диагностику рендера (`crates/prototype_rtx/src/bridge/hooks.rs:1557-1654`).

Draw detours анализируют состояние D3D9 и классифицируют проходы. Для подходящего world draw код может получить shader matrices, восстановить или сверить камеру с образцом основного рендера, временно применить трансформацию через scope, вызвать исходный draw и вернуть состояние. Обработчик indexed draw использует `VertexRangeGuard::prepare_indexed` (вызовы на строках 1073, 1106 и 1137), non-indexed — `prepare_non_indexed` (1227, 1249 и 1267). Обработчики UP находятся отдельно (`hooks.rs:984-1498`; реализация guard в `vertex_range_guard.rs`). Счётчик принятых мировых draw используется как условие API-обновления камеры.

## Камера и свет

Хук основного renderer view устанавливается из найденного layout движка; успешная установка не означает, что на конкретном запуске callback получил валидный образец камеры (`lib.rs:374-390`; реализация в `crates/prototype_rtx/src/engine/main_camera.rs`). На кадре API camera путь требует готовой камеры, не менее четырёх world draw за предыдущий кадр и образца main renderer. Если включён `ApiCameraEnabled`, при наличии capability вызывается Remix `SetupCamera`; иначе используется отмеченный кодом D3D9 fallback. `ApiCameraCutEnabled` включает отдельное обнаружение camera cuts (`crates/prototype_rtx/src/bridge/api_camera.rs:76-183`). Флаг в INI сам по себе не устанавливает D3D9 или engine hooks.

Engine lights снимаются на `LightingManager::CollectFrameLights`, затем API-код получает snapshot, применяет бюджет/конверсию и при активных возможностях создаёт и размещает Remix lights. Native additive light pass подавляется только когда API lights активны; при выключенном `ApiLightsEnabled` этот путь должен вернуться к native rendering (`crates/prototype_rtx/src/bridge/api_lights.rs:1-8,100-140`; engine hook: `crates/prototype_rtx/src/engine/lights.rs`). Это отдельный путь от чтения shader-констант D3D9.

## Материалы, render targets и ресурсы

`texture_bridge` инициализируется после основных device hooks. Он анализирует draw/material контекст, управляет routing и depth batching; решения зависят от текущего прохода и состояния кадра. Включение группы не доказывает корректный результат на стороне Remix (`crates/prototype_rtx/src/bridge/hooks.rs:1867-1877`; основные функции и INI в `crates/prototype_rtx/src/bridge/texture_bridge.rs`).

Для RT0/depth-stencil ведётся lock-free shadow state. Кэшированное описание RT0 надёжно только если перехваты границ render target установлены; иначе код запрашивает render target у D3D9 заново. Смена/сброс target инвалидирует кэш. Depth batching включается только при успешном query observation и установленных boundary hooks (`hooks.rs:140-189,1870-1877`). Границы включают методы D3D9 и дополнительные операции, поэтому их статус нужно читать отдельно от core device hooks.

`vertex_range_guard` отслеживает создание/блокировки VB/IB и теневое состояние привязок и диапазонов, проверяет диапазон фактического draw и может подготовить исправление небезопасного диапазона. Он применяется в нескольких draw-путях, но не заменяет проверку всех форматов или всех игровых ресурсов (`crates/prototype_rtx/src/bridge/vertex_range_guard.rs:1-10,975+`; вызовы из `hooks.rs`). Deferred releases ресурсов VRAM сбрасываются при выгрузке (`hooks.rs:1884-1903`).

## Частицы и query

`particle_probe` устанавливает наблюдение `Lock`/`Unlock` vertex buffer и предоставляет callbacks для записей в буферы. Он сам по себе не является рендерером частиц (`crates/prototype_rtx/src/bridge/particle_probe.rs:1-26,76-160,173-205`).

Отдельный `particle_query_replay` может отложить некоторые particle draws, связанные с occlusion query, и воспроизвести их в конце query-последовательности с сохранением/восстановлением части D3D9 state. Путь ограничен поддерживаемыми потоками/форматами, владельцем-потоком, размерами очереди и доступностью наблюдения записей; неподдерживаемые случаи отбрасываются. Он не меняет сами query results, но изменяет момент/порядок particle draw; это потенциальный источник визуальных регрессий и требует живой проверки (`crates/prototype_rtx/src/bridge/particle_query_replay.rs:356-404,427-455,475-613`).

`submission_diagnostics` наблюдает query `Issue`/`GetData`. Текущий код всегда вызывает исходный `GetData` и возвращает его результат; после 256 последовательных `S_FALSE` для одного вызова уступает квант потока. Прежнее подавление вызовов принудительно выключено независимо от запроса в INI или меню. Наблюдение также используется как предусловие включения depth boundaries (`crates/prototype_rtx/src/bridge/submission_diagnostics.rs`; включение в `bridge/hooks.rs`).

## Overlay и ввод

Overlay инициализируется после device hooks. Он рисуется в активном Present и обрабатывает `Insert`/`F10` для открытия и закрытия меню (`crates/prototype_rtx/src/bridge/hooks.rs:1877-1879`; `crates/prototype_rtx/src/overlay/imgui_menu.rs:1,563,633,971-972,1569-1571`). Вводный модуль ставит Win32 hooks для `SetCursorPos`, `ClipCursor`, `ShowCursor`, а также Raw Input, и лениво перехватывает DirectInput8 mouse `GetDeviceState`/`GetDeviceData` (`crates/prototype_rtx/src/overlay/input_hook.rs:1-10,196-269,382-492`). Управление состоянием cursor вызывается из активного Present (`lib.rs:114`). Фактическое поведение зависит от состояния overlay и доступности соответствующих API/hooks; наличие меню не гарантирует, что конкретный backend ввода был перехвачен.

Overlay позволяет менять часть runtime/INI параметров, включая `ApiCameraEnabled`, `ApiCameraCutEnabled`, `ApiLightsEnabled` и query throttle (`imgui_menu.rs:1133-1136,864-876`). Основная схема ключей и defaults определена в `crates/prototype_rtx/src/policy/remix_api_policy.rs` и `policy/ini_codec.rs`; значения актуального пользовательского INI могут отличаться от defaults в исходном коде.

## Сброс и ограничения

`hooked_reset` находится в `crates/prototype_rtx/src/bridge/hooks.rs:1499+`; он обслуживает D3D9 Reset и связанную с ним инвалидацию state. После device loss плагин остаётся suspended до Reset. При явной выгрузке overlay выключается, хуки отключаются/удаляются, сбрасываются API camera/light/atmosphere и texture/query/range state (`hooks.rs:1884-1903`). При завершении процесса COM/runtime порядок teardown не определён, поэтому код отдельно различает явную выгрузку DLL и завершение процесса (`crates/prototype_rtx/src/lib.rs:420-426`).

Документация описывает исходный код. Сигнатура, установка MinHook, callback HIT, валидный camera sample, принятый Remix API вызов и видимый результат — разные уровни подтверждения. Поведение на конкретной сборке игры и устойчивость при alt-tab, Reset/device loss и переключении режимов требуют runtime-проверки.
