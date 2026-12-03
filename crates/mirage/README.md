# Mirage

Минималистичный приватный браузер на Rust (`tao` + `wry`) поверх системного движка:
WebView2 на Windows, WebKitGTK на Linux, System WebView на Android.

## Что он не делает

- **Не сообщает сайту, что вы ушли со вкладки.** `src/stealth.js` выполняется в каждом фрейме
  раньше скриптов страницы: `document.hidden` всегда `false`, `visibilityState` всегда
  `"visible"`, `hasFocus()` всегда `true`. События `visibilitychange`, `blur`/`focus`,
  `pagehide`/`freeze` и уход мыши за окно до сайта не доходят. Записи `visibility-state`
  в Performance API скрыты, `sendBeacon` ничего не отправляет.
- **Не притормаживает фоновые вкладки** (Windows). Неактивные вкладки не скрываются, а
  сдвигаются за край окна; расчёт перекрытия окон и фоновое замедление таймеров в WebView2
  отключены. Поэтому сайт не может вычислить уход и по опозданию таймеров. Проверено:
  вкладка в фоне при свёрнутом на 10 с окне — опоздание таймера ≤ 14 мс, 0 событий.
- **Не пускает трекеры.** Запросы к ~70 доменам аналитики, рекламы и записи
  сессий (Google Analytics и Tag Manager, Яндекс.Метрика, пиксели Meta/TikTok/LinkedIn,
  Hotjar, Clarity, Criteo и др., список в `src/trackers.rs`) получают пустой ответ 403
  (Windows) или блокируются фильтром WebKit (Linux) и до сети не доходят. Счётчик заблокированных
  на странице виден на щите (только Windows: WebKitGTK о заблокированном не сообщает).
- **Ничего не хранит.** Приватная сессия во временной папке профиля (удаляется при
  следующем запуске, если движок держал её при выходе), нет истории, нет телеметрии,
  все запросы разрешений (камера, микрофон, геолокация…) отклоняются, отключены SmartScreen
  и `<a ping>`.
- **Не ходит по http без спроса.** Адреса открываются по HTTPS; http остаётся только для
  локальной сети или если адрес набран явно с `http://`. Схемы `file:`, `javascript:`,
  `mailto:` и ссылки на приложения заблокированы. Всплывающие окна открываются вкладками.

Кнопка «Стереть всё» закрывает вкладки и удаляет cookies, кэш и хранилища.

**Сохранять cookies** (по умолчанию выключено; на ПК кнопка-печенька рядом с корзиной,
на Android переключатель под «Они не узнают.»). Когда включено, cookies и хранилища сайтов
(localStorage, IndexedDB) переживают перезапуск и «Стереть всё», так что входы на сайтах
остаются. Кэш, история, автозаполнение и сохранённые пароли всё равно стираются при каждом
запуске и по «Стереть всё». На ПК профиль лежит в `%LOCALAPPDATA%\Mirage\profile`
(Linux: `~/.local/share/mirage/profile`), переключение действует после перезапуска Mirage.
На Android выключенный переключатель стирает всё при каждом запуске.
Горячие клавиши (когда фокус на панели): Ctrl+T, Ctrl+W, Ctrl+L, F5, Ctrl+Tab.

## Сборка

### Windows

```
cargo build -p mirage --release
```

Результат: `target/release/Mirage.exe` и рядом `WebView2Loader.dll` (на toolchain
`windows-gnu` нужна эта DLL, `build.rs` кладёт её сам; с MSVC загрузчик вшивается в exe).
WebView2 Runtime уже есть в Windows 10/11.

Адреса можно передать аргументами: `Mirage.exe example.com`.

Установщик — один файл `MirageSetup.exe` (`crates/mirage-setup`), Mirage и DLL лежат внутри него:

```
cargo build -p mirage --release
cargo build -p mirage-setup --release   # target/release/MirageSetup.exe
```

Ставит Mirage для текущего пользователя без прав администратора в
`%LOCALAPPDATA%\Programs\Mirage`, добавляет ярлыки в «Пуск» и на рабочий стол и запись
в «Параметры → Приложения», откуда Mirage удаляется. Повторный запуск обновляет установленную
версию. `/S` — без диалогов, `Uninstall.exe` (или `/uninstall`) — удаление.

### Linux

Нужны GTK 3 и WebKitGTK 4.1, например на Debian/Ubuntu:

```
sudo apt install libgtk-3-dev libwebkit2gtk-4.1-dev
cargo build -p mirage --release
```

### Android

Одна WebView на всё окно: вкладки — это запомненные адреса, вкладка при переключении
загружается заново. Стартовая страница служит адресной строкой и списком вкладок, на сайтах
справа внизу есть кнопка возврата к ней (⧉).

Нужны Android SDK, NDK, JDK 17+ и `rustup target add aarch64-linux-android`.
Gradle-проект лежит в `android/`; Kotlin-часть (`WryActivity`, `Rust`, `RustWebView`…)
генерирует wry при сборке Rust.

```
android/build.sh            # APK: android/app/build/outputs/apk/release/app-release.apk
android/build.sh --install  # и сразу поставить на телефон по adb
```

APK подписан debug-ключом, чтобы ставиться сразу; для публикации подпишите своим.

## Состояние

- Windows: собран и проверен вживую.
- Блокировка трекеров пока только на Windows (на Linux и Android нужен перехват
  запросов средствами WebKitGTK / Kotlin).
- Android: собран, установлен по adb на Galaxy S24 Ultra, запускается без падений.
- Linux: код проходит проверку типов (`cargo check`), но не запускался.
