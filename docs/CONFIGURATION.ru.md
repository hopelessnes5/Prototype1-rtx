# Конфигурация Prototype RTX

Документ описывает конфигурацию, которую читает текущий код, и различия между двумя шаблонами в репозитории: [`prototype_rtx.ini`](../prototype_rtx.ini) и [`configs/prototype_rtx.ini`](../configs/prototype_rtx.ini). Это сверка с исходниками, а не рекомендация конкретного набора графических параметров.

## Какой файл читает плагин

При инициализации плагин строит путь к `prototype_rtx.ini` в каталоге игры. Он не выбирает файл из `configs/` автоматически. Поэтому изменение `configs/prototype_rtx.ini` влияет на запуск только после копирования этого шаблона в каталог игры (или если именно этот путь указан вашим процессом установки). Поле `ini_path` затем используется при чтении, перезагрузке и сохранении настроек.

`F9` перечитывает INI. Настройки меню могут записываться в тот же файл в каталоге игры; сериализатор сохраняет комментарии, секции правил шейдеров и неизвестные ему поля. Значения булевых параметров обычно читаются как целые числа (`0` — выкл., ненулевое — вкл.); парсер Remix API также принимает `true/false`, `yes/no`, `on/off`. Числовые параметры могут ограничиваться допустимым диапазоном в коде.

Основные места реализации: [`texture_bridge.rs`](../crates/prototype_rtx/src/bridge/texture_bridge.rs) (путь, чтение групп, диагностика), [`ini_codec.rs`](../crates/prototype_rtx/src/policy/ini_codec.rs) (сохранение), [`imgui_menu.rs`](../crates/prototype_rtx/src/overlay/imgui_menu.rs) (меню и перезагрузка), [`remix_api_policy.rs`](../crates/prototype_rtx/src/policy/remix_api_policy.rs) (параметры API).

## Горячие клавиши

- `Insert` или `F10` — открыть/закрыть внутриигровое меню Prototype RTX. В меню доступны живые переключатели и сохранение параметров, представленных интерфейсом.
- `F9` — перечитать настройки из INI; применимость к конкретному параметру зависит от его обработчика.
- `F6` — сменить режим видимости, если установлен проверенный хук: `0 ↔ 4`, когда включён Smart 360, иначе `0 ↔ 3`. При отсутствии хука команда игнорируется. Другие режимы можно задать через `[Visibility]`.
- `F8` — клавиша захвата по умолчанию, потому что `Diagnostics/CaptureKey=119` (виртуальный код F8). `CaptureKey=0` выключает клавиатурный запуск. Значение ограничивается диапазоном 0–255.
- `Alt+X` — меню NVIDIA RTX Remix; это сочетание не является командой плагина.

Старое упоминание `F7` как переключателя маршрутизации не соответствует текущему коду: в `texture_bridge.rs` отмечено, что этот переключатель удалён.

## Группы и распознаваемые параметры

Ниже перечислены ключи из двух INI-шаблонов, для которых в текущем коде есть обработчик. Описание говорит о назначении параметра по коду; оно не обещает конкретный визуальный результат на каждом runtime или сцене.

### `[Textures]`

- `Enabled` — включает/выключает общий путь обработки текстурного моста.

### `[Compatibility]`

- `RasterizeDepthPrepasses` — обработка depth-prepass draw.
- `FixPlanarLodUV`, `FixOpaqueMidgroundAlpha` — правила UV планарного LOD и альфа-обработки непрозрачного midground.
- `FixWaterMaterial` — запрашивает водный материал; он включается только при наличии `rtx-remix/mods/prototype_rtx_water/mod.usda` рядом с игрой.
- `RasterizeAdditiveLightPasses`, `RasterizeSoftEffects`, `RasterizeVolumeSmoke` — соответствующие маршруты растеризации.
- `ApproximateVehiclePaint`, `FixSolidVehicleMaterials`, `FixVehicleGlass` — обработка материалов транспорта.
- `RouteSoftParticleSprites`, `RouteDirectParticleSprites`, `FixAdditiveSpriteOpacity`, `CaptureFireVertexColor` — маршруты/коррекции частиц и аддитивных спрайтов.
- `FixBackdropColor` — коррекция цвета backdrop.
- `RouteWindowGlow`, `RouteFacadeGlow` — маршруты свечения окон и фасадов.
- `FixVertexBufferRange` — включает защиту проверки диапазона вершин (`VertexRangeGuard`).

Также код умеет читать `CaptureSpriteVertexColor`, `IsolateParticleTextures`, `ReplayQueriedParticles`, `CaptureVolumeSmoke`, `CaptureBakedBusMaterial`, `CapturePremultipliedAtlas` и `SplitParticleBlend`, хотя этих ключей нет в рассматриваемых шаблонах. Не добавляйте их как документированные пользовательские параметры без отдельной проверки нужного поведения.

### `[Diagnostics]`

- `AutoCapture` — автоматический диагностический захват.
- `MaxTextureDumps` — максимум выгружаемых текстур (код ограничивает значение сверху 256).
- `MaxManagedTextureDumps` — лимит managed-текстур (сверху 64).
- `SamplesPerShaderPair` — число образцов на пару шейдеров (код ограничивает диапазоном 1–16).
- `CaptureKey` — клавиша захвата; `119` соответствует F8, `0` отключает клавиатурный триггер.

В шаблонах также приведён пример секции `[PS_0123456789ABCDEF]`: `AlbedoSampler` выбирает sampler для albedo, `TexcoordIndex` выбирает входной UV-набор. Значение `-1` оставляет выбор правилу проверенной пары PS/VS или сохраняет текущую маршрутизацию; `0..7` задаёт UV-набор явно. Примерный hash нужно заменить реальным hash пиксельного шейдера. Это не глобальные ключи секции `[Compatibility]`.

### `[Visibility]`

- `Mode`: `0` — исходная отсечка игры; `1` — режим с ограниченной областью; `2` — nearby 360; `3` — полный legacy 360; `4` — Smart 360. Проверка установки хука и поддерживаемых сборок движка остаётся значимой.
- `MarginUnits`, `MaxAddedPerTask`, `NearbyRadius` — параметры ограниченных режимов. Для `Mode=4` основное поведение настраивается группой `[Smart360]`.

### `[Smart360]`

- `Smart360Enabled` — общий переключатель логики Smart 360.
- `NativeShadowOptimization`, `DepthPassOptimization`, `Smart360OffscreenDepthSkip`, `Smart360DepthMinPrimitives` — настройки оптимизации теневых и depth-проходов.
- `Smart360CullRearParticles` — отсечение части частиц позади камеры.
- `Smart360NearDistance`, `Smart360MediumDistance`, `Smart360FarDistance` — границы дистанционных уровней; `Smart360CloseMinRadius`, `Smart360NearMinRadius`, `Smart360MediumMinRadius`, `Smart360FarMinRadius` — пороги размера для уровней.
- `Smart360Hysteresis` — гистерезис классификации.
- `Smart360SunAware`, `Smart360PreserveReflections`, `Smart360PreserveLights`, `Smart360PreserveEmissives` — правила сохранения объектов по назначению.
- `Smart360ArchitectureLOD`, `Smart360EmissiveLOD` — правила LOD для архитектуры и эмиссивных объектов.
- `Smart360Diagnostics` — диагностическая телеметрия Smart 360.

Режим 4 использует эту группу; настройка параметров не гарантирует, что игра или runtime передаст все ожидаемые объекты.

### `[Sun]`

- `Enabled` — включает наблюдение за данными солнца оригинального неба.
- `EnableFallbackLight` — разрешает fallback-направленный источник света для оригинального неба.
- `RadianceScale` — масштаб излучения; код принимает конечное значение от 0 до 100, иначе использует значение по умолчанию.

`SyncNumos` присутствует в обоих шаблонах, но текущая реализация его не читает. Настройка не включает синхронизацию NUMOS. В `sun_bridge.rs` конфигурация солнца явно описана как относящаяся к original sky, а лог сообщает `Numos untouched`. Значение `SyncNumos=1` — неработающий/устаревший ключ, его нельзя трактовать как подтверждённую функцию.

### `[RemixApi]`

Реально обрабатываемые категории:

- `ApiCameraEnabled`, `ApiCameraCutEnabled` — камера и обнаружение скачка камеры (пороговые параметры ниже).
- `ApiLightsEnabled` — извлечение и передача источников света движка.
- `ApiAtmosphereEnabled` — синхронизация параметров атмосферы.
- `StaticFfpBypass` — отдельный Stage 0 путь Fixed Function Pipeline для классифицированных статических draw; это не API-перенос геометрии.
- `StaticFfpExcludeVs` — список hash вершинных шейдеров, исключаемых из этого пути.
- `ApiCameraCutTeleportMeters`, `ApiCameraCutAngleDegrees`, `ApiCameraCutFovDeltaDegrees`, `ApiCameraCutMenuIdleFrames` — пороги обнаружения camera cut.
- `ApiLightsMaxCount`, `ApiLightsRadius`, `ApiRearLightsRadius`, `ApiPointLightIntensityScale`, `ApiSpotLightIntensityScale`, `ApiLightsMinRadius` — бюджет, радиусы и масштабы света.
- `ApiLightsSuppressNativePointPass`, `ApiLightsSplitVehicleHeadlights`, `ApiLightsVehicleHeadlightHalfSpacing` — подавление соответствующего native additive pass и разнесение парных фар.
- `ApiPointLightRadiusScale`, `ApiSpotLightRadiusScale`, `ApiPointLightColorScale`, `ApiSpotLightColorScale`, `ApiDynamicLightIntensityScale`, `ApiDynamicLightRadiusScale`, `ApiLightVolumetricScale` — дополнительные масштабы радиуса, цвета, яркости и volumetric.
- `ApiAtmosphereSyncFog`, `ApiAtmosphereSyncColorGrade`, `ApiAtmosphereSyncGameValues` — включение отдельных частей синхронизации.
- `ApiAtmosphereDirtyEpsilon`, `ApiAtmosphereFogColorStrength`, `ApiAtmosphereGradeStrength` — порог обновления и масштабы параметров атмосферы/цветокоррекции.

Значения числовых настроек камеры, света и атмосферы очищаются/ограничиваются кодом `RemixApiConfig::sanitized`; при необычном вводе фактическое значение может отличаться от записанного.

**Важные ограничения:** `ApiWaterEnabled` и `ApiStaticWorldEnabled` парсятся, сохраняются меню и имеют поля конфигурации, но в этой версии зарезервированы для будущего этапа. Включение этих ключей не реализует Remix API-перенос воды или статического мира. Камера также не обязательно отправляется через `SetupCamera`: для проверенного 32-битного Remix Plus 2.0.0 этот слот отсутствует (`NULL`), и `api_camera.rs` использует предусмотренный D3D9 fallback.

### `[Performance]`

- `ThrottleQueryGetData` читается из INI, но текущий `set_query_throttle_enabled` принудительно оставляет прежний throttle выключенным: оригинальный `GetData` вызывается при каждом опросе и его результат сохраняется. При длинной последовательности одинаковых ответов `S_FALSE` код отдельно уступает квант потока. Значения шаблонов расходятся, но `1` сейчас не включает прежнее подавление вызовов.

### `[Particles]`

- `DisableSmoke`, `DisableFire`, `DisableDustAndSprites`, `DisableParticleQueryReplay` — отключают соответствующие категории/повтор результатов particle queries.
- `ParticleMaxDistance` — предел дистанции; `0` означает без ограничения. Некорректное отрицательное/нечисловое значение нормализуется.
- `ParticleMaxDrawsPerFrame` — бюджет draw за кадр; `0` означает без ограничения. Значение ограничивается кодом.

Параметры применяются в политике частиц и не являются гарантией полного удаления каждого эффекта: классификация зависит от распознанных типов draw.

## Чем отличаются шаблоны

В шаблонах различаются значения, а не путь загрузки. Корневой [`prototype_rtx.ini`](../prototype_rtx.ini) служит стартовым профилем с исходной видимостью; [`configs/prototype_rtx.ini`](../configs/prototype_rtx.ini) — более включённый пример конфигурации. На момент сверки:

| Параметр | `prototype_rtx.ini` | `configs/prototype_rtx.ini` |
|---|---:|---:|
| `[Visibility] Mode` | `0` | `4` |
| `[RemixApi] StaticFfpBypass` | `0` | `1` |
| `[Performance] ThrottleQueryGetData` | `0` | `1` |
| `[RemixApi] ApiPointLightIntensityScale` | `1.0` | `1.84` |
| `[RemixApi] ApiSpotLightIntensityScale` | `1.35` | `1.90` |
| `[RemixApi] ApiPointLightRadiusScale` | `1.0` | `1.48` |
| `[RemixApi] ApiLightVolumetricScale` | `1.0` | `4.00` |
| `[RemixApi] ApiAtmosphereFogColorStrength` | `1.0` | `2.00` |
| `[RemixApi] ApiAtmosphereGradeStrength` | `0.20` | `1.00` |
| `[Compatibility] RouteFacadeGlow` | отсутствует (код по умолчанию включает) | `1` |

Остальные заметные различия — формат десятичных чисел и пробелы вокруг `=`; парсеры обрезают пробелы. В обоих файлах `SyncNumos=1`, `ApiWaterEnabled=0` и `ApiStaticWorldEnabled=0`. Root INI не содержит явного `RouteFacadeGlow`, но обработчик использует `1` как значение по умолчанию. Ни один шаблон автоматически не копируется в игру самим INI-парсером.

## Диагностика и безопасная проверка настройки

1. Убедитесь, что редактируете `prototype_rtx.ini` в каталоге игры: при старте плагин формирует именно этот путь.
2. Для однозначной проверки меняйте один параметр, примените `F9` и смотрите журнал плагина. При загрузке печатаются, в частности, статусы водного пакета и частиц; запрос включения прежнего query throttle сообщает, что он отключён. Remix API пишет состояние и ошибки вызовов.
3. Для захвата диагностики проверьте `Diagnostics/CaptureKey`; шаблонное `119` — F8. Ограничения `MaxTextureDumps` и `MaxManagedTextureDumps` действуют независимо.
4. Не используйте `SyncNumos`, `ApiWaterEnabled=1` или `ApiStaticWorldEnabled=1` как диагностический переключатель ожидаемой функции: текущий код не подтверждает такую работу.

Полезные исходники: [`sun_bridge.rs`](../crates/prototype_rtx/src/bridge/sun_bridge.rs), [`api_camera.rs`](../crates/prototype_rtx/src/bridge/api_camera.rs), [`api_lights.rs`](../crates/prototype_rtx/src/bridge/api_lights.rs), [`api_atmosphere.rs`](../crates/prototype_rtx/src/bridge/api_atmosphere.rs), [`particles_policy.rs`](../crates/prototype_rtx/src/policy/particles_policy.rs), [`visibility_policy.rs`](../crates/prototype_rtx/src/policy/visibility_policy.rs), [`static_ffp_policy.rs`](../crates/prototype_rtx/src/policy/static_ffp_policy.rs).
