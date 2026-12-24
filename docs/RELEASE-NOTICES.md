# Уведомления для релизных архивов

В каждом из четырёх tar.gz и в ZIP для Windows рядом с программой лежат `LICENSE` (лицензия программы,
GPL-3.0-or-later) и `THIRD-PARTY-LICENSES`.

Все лицензии зависимостей из `deny.toml` (MIT, Apache-2.0, BSD-3-Clause, ISC, Unicode-3.0, Zlib,
CDLA-Permissive-2.0, MPL-2.0 у option-ext, Apache-2.0 WITH LLVM-exception) совместимы с GPL-3.0.
В исходниках `security-framework` (только macOS) часть документации взята у Apple под Apple Public Source
License 2.0; это комментарии, в программу они не попадают, а сам пакет распространяется под MIT или Apache-2.0.

В начале файла `THIRD-PARTY-LICENSES` указаны цель, ревизия Rust, SHA-256 Cargo.lock, пакеты с версиями,
источники и соответствующие им тексты. Одинаковые тексты приведены один раз в приложении, по SHA-256.
Этот файл читается без сети. Тексты в приложении сохраняют исходные переводы строк.

## Что проверяет упаковка

1. [Сценарий выпуска](../.github/workflows/release.yml) собирает и пакует один и тот же коммит на
   раннерах GitHub. Версия Rust в нём закреплена, а цели Linux и Windows собираются в контейнере
   Debian 12: компиляторы те же, для которых проверены уведомления.
   [release-build.sh](../scripts/release-build.sh) сохраняет [сообщения Cargo](https://doc.rust-lang.org/cargo/reference/external-tools.html#json-messages)
   того запуска, который создал программу. При явном `--target` даже для родной архитектуры
   Cargo разделяет файлы цели и инструменты хоста. Команда `capture` выбирает `compiler-artifact`
   с выходом под `<target>/release/`, требует успешный `build-finished` и присутствие CLI.
   Рядом с программой ложится `notice-graph.json` с пакетами, features и версиями инструментов,
   без локальных путей.
2. [Генератор формата 1](../scripts/notices.py) использует стандартную библиотеку Python 3.9+.
   Его вызывает [упаковка](../scripts/release_pack.py). Команда `render` сравнивает результат `capture` с [графом цели](../notices/graphs).
   Закреплены полная ревизия rustc и для Windows также версия GCC и макросы версии MinGW.
   [Контрольные суммы](../notices/inputs.json) охватывают манифесты, build.rs, Cargo.lock,
   конфигурацию Rust и Cargo в проекте, скрипт сборки, генератор, графы, материалы и пять
   итоговых файлов. При ошибке `capture` сборка получает `failed notice-graph`. При любом
   несовпадении останавливается весь выпуск.
3. [Каталог](../notices/catalog.json) хранит для каждого ключа источник, условия из оригинала
   и соответствие имени материала его SHA-256. Для crates.io есть и контрольная сумма дистрибутива.
   [Тексты](../notices/texts.json) хранятся как строки UTF-8 с разделителями, образующие исходные
   байты при конкатенации. [Дополнения по платформам](../notices/platforms.json) учитывают
   входы вне графа проекта, включая библиотеки из поставки Rust и встроенные данные.
   Генератор не скачивает материалы при упаковке.

Имена, версии и features пакетов из графов сверяются с `cargo tree` ещё и в каждом pull request
([notice_graphs.py](../scripts/notice_graphs.py), часть quality в `check.sh`), без сборки.

## Как обновить

Уведомления обновляют, когда меняются зависимости, версия Rust, образ контейнера или скрипт сборки. Новую
версию Rust нужно записать в `rust-toolchain.toml` и в `release.yml` (`RUSTUP_TOOLCHAIN`), новый образ - в
`release.yml` (`container`).
Проверить обновление без выпуска можно запуском `Release` в режиме `check`.

Работать в изолированных копиях одного коммита: цели Linux и Windows - в том же образе, что в
`release.yml`, цели macOS - на Mac. Для каждой цели задать
`t`, существующий отдельный каталог `work`, `CARGO_TARGET_DIR` и короткий `NAPARNIK_BUILD_COMMIT`.
Сохранить настройки [скрипта сборки](../scripts/release-build.sh), включая `setup_musl`
на Linux. Использовать resolver 3, профиль release и обычные features пакета.
При наличии зависимостей в кеше можно задать `CARGO_NET_OFFLINE=true`.

```bash
cargo build -p naparnik-cli --release --locked --target "$t" \
    --message-format=json-render-diagnostics > "$work/messages"
python3 -I scripts/notices.py capture "$t" "$work/messages" > "$work/$t.json"
diff -u "notices/graphs/$t.json" "$work/$t.json"
cargo tree -p naparnik-cli --locked --offline --target "$t" \
    --edges normal,no-proc-macro --prefix none --format '{p}'
```

Сверить множества имён и версий с деревом. Проверить features по сообщениям компилятора,
повторить наблюдение линковки ниже и перенести проверенные графы в `notices/graphs/`.
Для изменившихся SDK, системных архивов, Rust, данных и исключений пересмотреть исходные
уведомления вручную. Для нового текста вне реестра внести в каталог ссылку с версией,
имя и SHA-256 исходных байтов, в `texts.json` под этим ключом положить
`raw.decode("utf-8").splitlines(keepends=True)`, привязать ключ компонента к нужным целям.
При смене компилятора обновить также версии поддельных компиляторов в `release_test.sh`.
Контроль версии компилятора не обнаруживает замену системных файлов той же версии.

На Linux с Python 3.11+ указать каталог кеша Cargo с файлами `.crate` для всех пяти целей.
[Импортёр](../scripts/notice_sources.py) сверяет каждый дистрибутив с Cargo.lock, читает
манифест и тексты без распаковки на диск. Платформенные дополнения он переносит из проверенного
каталога с контролем SHA-256. В рабочей копии с Git просмотреть различия и новые вложенные лицензии перед `seal`.

```bash
python3 -I scripts/notice_sources.py "$HOME/.cargo/registry/cache/index.crates.io-1949cf8c6b5b557f"
git diff -- notices
python3 -I scripts/notices.py seal
python3 -I scripts/notices.py render "$t" "$work/$t.json" > "$work/THIRD-PARTY-LICENSES"
python3 -I scripts/notices.py render "$t" "$work/$t.json" | cmp - "$work/THIRD-PARTY-LICENSES"
```

Повторить последние две команды для всех целей. Проверить изменения `inputs.json`.
Запустить `bash scripts/tests/release_test.sh`.
В обычной упаковке `seal` не вызывается.

## Что попадает в программу при линковке

Кроме пакетов из графов в программу входят части стандартной библиотеки Rust и системных библиотек. Их
находят по журналу ThinLTO и карте линкера: сборка с параметрами и окружением `release-build.sh`, к
которым добавлены журнал, печать аргументов и запись карты. Для Apple ld параметр `maparg` равен
`-Wl,-map,$work/link.map`, для rust-lld на ARM Linux - `-Map=$work/link.map`,
для остальных - `-Wl,-Map,$work/link.map`.

```bash
RUSTC_LOG=rustc_codegen_llvm::back::lto=info cargo rustc --release --locked \
    --target "$t" -p naparnik-cli --bin naparnik --message-format=json-render-diagnostics \
    -- --print=link-args -C "link-arg=$maparg" > "$work/messages" 2> "$work/build.log"
```

[Графы](../notices/graphs) содержат все библиотеки цели, в том числе те, от которых после оптимизации мог не
остаться код. За их пределами только инструменты хоста (cc, tokio-macros), тестовые зависимости и
naparnik-testkit. Сверх графов уведомления учитывают:

- на всех целях - стандартную библиотеку Rust с её десятью внешними библиотеками, compiler_builtins, нативный
  код ring и встроенные данные: синтаксисы и темы two-face, данные ICU, корневые сертификаты, имена
  знаков и ширины символов Adobe для чтения PDF;
- **Linux** - libc и стартовые объекты из поставки Rust: musl 1.2.5, CRT GCC 9.4.0 и LLVM libunwind.
  Динамических зависимостей нет;
- **Windows** - стартовые объекты и части MinGW-w64 10.0.0 (libmingw32, libmingwex, libmsvcrt) и GCC 12
  (libgcc, libgcc_eh), базу часовых поясов. Остальное - системные DLL;
- **macOS** - других статических библиотек нет, программа использует системные Security.framework,
  CoreFoundation.framework, libiconv и libSystem.

Отдельные DLL, dylib или so вместе с программой не поставляются. Прямые импорты показывают `readelf -d`,
`x86_64-w64-mingw32-objdump -p` и `otool -L`.

## Границы проверки

[Тест скриптов](../scripts/tests/release_test.sh) запускает обычную сборку и упаковку с поддельными
Cargo и компиляторами. Проверяются точный состав каждого архива, тексты и повторная генерация,
потеря и подмена графа, изменение features, версии GCC, манифеста, lock-файла и повреждение материалов.

В реальных сборках для каждой цели отдельно проверены побайтовое совпадение графа с
зафиксированным и два вызова `render` с фактическими данными. Проверена воспроизводимость
уведомлений. Бинарники не подписывали, не публиковали и не проверяли на побайтовую
воспроизводимость. Полнота атрибуции поставляемых с SDK файлов ограничена видимыми
входами линкера и данными поставщика. Объекты поставщика из исходников заново не собирались.

## Проверка источников

Повторный импорт из 274 проверенных по Cargo.lock дистрибутивов дал
побайтово те же `catalog.json` и `texts.json`. Для выборки ниже заново скачаны оригинальные
`.crate` с static.crates.io. Сверены хеши архивов и байты всех отдельных файлов уведомлений
в них. В таблице приведены первые 12 знаков SHA-256, полные хеши с URL и именами файлов
находятся [в каталоге](../notices/catalog.json).

| Пакет | Цели | Архив | Пример сверенного текста | Текст |
| --- | --- | --- | --- | --- |
| encoding_rs 0.8.44 | все | `89253175e704` | LICENSE-WHATWG | `838118388fe5` |
| io-lifetimes 2.0.4 | все | `06432fb54d3b` | COPYRIGHT | `495c30b45120` |
| io-lifetimes 3.0.2 | все | `b28156deaa5f` | COPYRIGHT | `495c30b45120` |
| option-ext 0.2.0 | все | `04744f49eae9` | LICENSE.txt | `66a3107d5ad6` |
| ring 0.17.14 | все | `a4689e6c2294` | LICENSE-BoringSSL | `005fc765ddc5` |
| two-face 0.5.3+bat-0.27.0 | все | `8476eba391d0` | LICENSE-MIT | `7206e5cec386` |
| webpki-roots 1.0.12 | все | `7265c9301c16` | LICENSE | `e271993808fe` |
| security-framework 3.7.0 | macOS | `b7f4bc775c73` | THIRD_PARTY | `522fccc56dcb` |
| winx 0.36.5 | Windows | `18e241e21bf0` | LICENSE | `268872b9816f` |

Особые материалы проверяются отдельно от поля `license` в манифесте.

- Для неизменённого `option-ext` в уведомлении есть указатель на точный архив исходников
  и текст [MPL 2.0](https://www.mozilla.org/en-US/MPL/2.0/). При изменениях исходников
  нужно пересмотреть способ их предоставления. Для [Apache 2.0](https://www.apache.org/licenses/LICENSE-2.0)
  проверяются и сопутствующие NOTICE. Сохранены оба варианта двойных лицензий.
- В `ring` учтены BoringSSL, прочие заимствования, once_cell, Fiat и различные заголовки
  исходников с уведомлениями, всего 60 записей. Для `two-face` сохранены NOTICE из README,
  лицензии [bat 0.27.0](https://github.com/sharkdp/bat/tree/v0.27.0) и
  [вложенные уведомления](https://docs.rs/two-face/0.5.3+bat-0.27.0/two_face/acknowledgement/index.html).
  Из `generated/acknowledgements_full.bin` извлечены тексты для 70 синтаксисов и 12 тем
  (zlib, bincode, little-endian). При изменении формата или версии нужен новый разбор.
- В графах всех целей есть данные ICU 2.4.0 и webpki-roots 1.0.12 со своими текстами.
  У `winapi-x86_64-pc-windows-gnu` 0.4.0 в дистрибутиве есть ссылка в build.rs без самих
  лицензий. Тексты [из каталога x86_64](https://github.com/retep998/winapi-rs/tree/0.3.9/x86_64)
  совпали с LICENSE-MIT и LICENSE-APACHE зафиксированного winapi 0.3.9.
  Для `jiff-tzdb` 1.0.0 добавлен LICENSE из [tzdata 2026f](https://data.iana.org/time-zones/releases/tzdata2026f.tar.gz).
- В дистрибутиве `alloc-stdlib` 0.2.4 нет текста лицензии. LICENSE
  [его репозитория](https://github.com/dropbox/rust-alloc-no-stdlib/tree/ae42d22078b98549e987d2f03d12df7b984fde47)
  на коммите этой версии совпал с LICENSE пакета `alloc-no-stdlib` 2.0.4. В `brotli-decompressor` учтён и заголовок
  таблицы из `src/context.rs`: она взята у Google под MIT.
- Список имён знаков в `lopdf` 0.48.0 (`src/encodings/glyphnames.rs`) сделан из
  [Adobe Glyph List 2.0](https://github.com/adobe-type-tools/agl-aglfn/blob/0276763a3cdf204a1badc283d90f5bc7ac13130d/glyphlist.txt),
  хотя сам пакет об этом не говорит: в нём есть 4280 из 4281 имени этого списка, у 4190 тот же код. Поэтому к
  уведомлениям добавлен заголовок списка с лицензией BSD-3-Clause. Откуда ещё 215 имён, установить не удалось,
  в основном это имена из шрифтов TeX. При новой версии `lopdf` список нужно сверить снова.
- Ширины символов ASCII в `crates/naparnik-tools/src/fs/pdf/signs.rs` совпадают с `Helvetica.afm` и `Times-Roman.afm`,
  которые Adobe опубликовала для стандартных шрифтов PDF. Сами файлы AFM в программу не входят. Добавлены условия Adobe
  и строки Notice из [копии этих файлов в Matplotlib](https://github.com/matplotlib/matplotlib/tree/8d64f03a1f501ba0019279bf2f8db3930d1fe33f/lib/matplotlib/mpl-data/fonts/pdfcorefonts),
  без абзаца, который дописали разработчики Matplotlib.
- Для Rust взяты тексты из поставки и раздел in-tree files из `COPYRIGHT-library.html`
  (удалена HTML-разметка, нормализованы пробелы по краям строк). Десять внешних библиотек
  из sysroot сверены с [library/Cargo.lock](https://github.com/rust-lang/rust/blob/20ddd01716a87c0fcf06ae4752d85a4abc15bcdf/library/Cargo.lock)
  с SHA-256 `45e36114b9fbeb1a778c470ea4e3a6e31b9ac2029de0d9a7077abac757ec0b29`.
  Их ключи начинаются с `rust-std/`. Так различаются, например, libc 0.2.189 из Rust
  и 0.2.191 из проекта. Для compiler_builtins 0.1.160 добавлены собственный текст и
  лицензия compiler-rt соответствующей ревизии LLVM.
- Для [сборки musl в Rust](https://github.com/rust-lang/rust/blob/20ddd01716a87c0fcf06ae4752d85a4abc15bcdf/src/ci/docker/scripts/musl-toolchain.sh)
  учтены патчи поставщика. COPYRIGHT и дополнительные заголовки взяты из
  [musl 1.2.5](https://www.musl-libc.org/releases/musl-1.2.5.tar.gz)
  с SHA-256 `a9a118bbe84d8764da0ea0d28b3ab3fae8477fc7e4085d90102b8596fc7c75e4`.
  Заголовки memcpy и memset для ARM привязаны только к этой архитектуре.
  У версий GCC 9.4.0 и 12.2.0 совпали COPYING3 и COPYING.RUNTIME, заголовки исходников
  сохранены по версиям. Для MinGW дополнены друг другом copyright пакета Debian,
  COPYING, AUTHORS и заголовки файлов upstream v10.0.0.
