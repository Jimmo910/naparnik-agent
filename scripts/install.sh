#!/bin/sh
# Install naparnik for the current user (Linux, macOS). Never uses sudo, never edits shell profiles.
#   ./install.sh                     copy ./naparnik (next to this script) to ~/.local/bin
#   ./install.sh --prefix DIR        copy it to DIR/bin instead (a relative DIR is taken from the
#                                    current directory)
#   ./install.sh --binary FILE       install FILE instead of ./naparnik
#   ./install.sh --uninstall         remove the installed copy (also with --prefix); a file there that
#                                    is not naparnik (its `--version` does not start with "naparnik "
#                                    and it differs from the binary to install) is left in place
# An identical working copy stays. Save a different file if it reports no naparnik version.
# The new copy must answer `--version` with "naparnik …" before it replaces the old one: an archive for
# another architecture fails with a message and the installed copy stays.
# No shell profile, PATH or other setting is changed (when the directory
# is not in PATH it prints the line to add, for fish `fish_add_path`).
# On macOS the quarantine attribute is removed from the installed copy only.
# POSIX sh (dash, BusyBox ash, bash): no bash features, so it runs on Alpine as `sh install.sh` too.
set -eu

name="naparnik"
# The directory of this script: `$0` is its path when run as `./install.sh` or `sh path/install.sh`
# (CDPATH would make `cd` print the directory).
case "$0" in
    */*) here="$(CDPATH='' cd -- "${0%/*}" && pwd)" ;;
    *) here="$(pwd)" ;;
esac
prefix="${HOME:?HOME is not set}/.local"
binary="$here/$name"
uninstall=0

usage() {
    echo "использование: install.sh [--prefix КАТАЛОГ] [--binary ФАЙЛ] [--uninstall]"
}

while [ "$#" -gt 0 ]; do
    case "$1" in
        --prefix)
            [ "$#" -ge 2 ] || { usage >&2; exit 2; }
            [ -n "$2" ] || { echo "ошибка: --prefix: нужен каталог (пустое значение означало бы /bin)" >&2; exit 2; }
            prefix="$2"
            shift 2
            ;;
        --binary)
            [ "$#" -ge 2 ] || { usage >&2; exit 2; }
            binary="$2"
            shift 2
            ;;
        --uninstall)
            uninstall=1
            shift
            ;;
        -h | --help)
            usage
            exit 0
            ;;
        *)
            echo "ошибка: неизвестный аргумент: $1" >&2
            usage >&2
            exit 2
            ;;
    esac
done

bindir="${prefix%/}/bin"
# An absolute directory for the PATH advice (a relative one in PATH depends on the current
# directory) and for the commands below (a path starting with a dash would read as an option).
case "$bindir" in
    /*) ;;
    *)
        while :; do
            case "$bindir" in
                ./*) bindir="${bindir#./}" ;;
                *) break ;;
            esac
        done
        cwd="$(pwd)"
        bindir="${cwd%/}/$bindir"
        ;;
esac
dest="$bindir/$name"

same_binary() {
    [ -f "$binary" ] && [ -f "$dest" ] && cmp -s -- "$binary" "$dest"
}

# Whether `$dest` is a naparnik binary: byte-identical to the binary to install, or its first
# `--version` line starts with "naparnik " (any version of it).
is_naparnik() {
    if same_binary; then
        return 0
    fi
    [ -f "$dest" ] && [ -x "$dest" ] || return 1
    version="$("$dest" --version 2> /dev/null < /dev/null)" || return 1
    case "$version" in
        "naparnik "*) return 0 ;;
        *) return 1 ;;
    esac
}

# The version FILE names (`naparnik <version> ...`); nothing when it does not run or is another program.
version_of() {
    line="$("$1" --version 2> /dev/null < /dev/null)" || return 0
    case "$line" in
        "naparnik "*)
            line="${line#naparnik }"
            printf '%s\n' "${line%% *}"
            ;;
    esac
}

if [ "$uninstall" = 1 ]; then
    if [ ! -e "$dest" ] && [ ! -L "$dest" ]; then
        printf 'naparnik не установлен: файла %s нет\n' "$dest"
        exit 0
    fi
    if ! is_naparnik; then
        printf 'ошибка: %s - не naparnik (его --version не начинается с "naparnik "); файл оставлен на месте\n' "$dest" >&2
        exit 1
    fi
    rm -f -- "$dest"
    printf 'Удалено: %s\n' "$dest"
    printf 'Сохранённый ключ API, настройки и журналы сессий остались на месте (ключ удаляет команда naparnik logout, её выполняют до удаления программы).\n'
    exit 0
fi

if [ ! -f "$binary" ]; then
    printf 'ошибка: не найден %s (запустите install.sh из распакованного архива или укажите --binary ФАЙЛ)\n' "$binary" >&2
    exit 1
fi

# Run by root (sudo) for a home that belongs to someone else: the copy would be root's.
if [ "$(id -u)" = 0 ]; then
    # shellcheck disable=SC2012 # the owner's id only, no file names
    home_owner="$(ls -ldn -- "$HOME" 2> /dev/null | awk '{print $3}')"
    if [ -n "$home_owner" ] && [ "$home_owner" != 0 ]; then
        printf 'предупреждение: запуск от root, а каталог %s принадлежит пользователю с id %s: установленный файл будет принадлежать root. Запускайте install.sh без sudo.\n' "$HOME" "$home_owner" >&2
    fi
fi

# macOS: a downloaded archive marks its files with com.apple.quarantine; Gatekeeper would then block
# the unsigned binary (also its `--version` check below). Only our own copy is touched
# (`xattr -d attr_name file`, checked with `xattr -h` on macOS 15).
unquarantine() {
    if [ "$(uname -s)" = "Darwin" ] && command -v xattr > /dev/null 2>&1; then
        xattr -d com.apple.quarantine "$1" 2> /dev/null || true
    fi
}

# Decline overwrites if the name was taken meanwhile. mv can return success after declining.
move_to_free_name() {
    if [ -e "$2" ] || [ -L "$2" ]; then return 1; fi
    mv -i "$1" "$2" < /dev/null && [ ! -e "$1" ] && [ ! -L "$1" ]
}

# Rename within bindir so even a dangling symlink survives as a link.
save_unrecognized_file() {
    saved="$dest.saved"
    suffix=2
    while [ -e "$saved" ] || [ -L "$saved" ]; do
        saved="$dest.saved.$suffix"
        suffix=$((suffix + 1))
    done
    if ! move_to_free_name "$dest" "$saved"; then
        printf 'ошибка: не удалось сохранить прежний файл %s, установка отменена\n' "$dest" >&2
        exit 1
    fi
}

install_checked_copy() {
    saved=""
    if [ -z "$was" ] && { [ -e "$dest" ] || [ -L "$dest" ]; } && ! same_binary; then
        save_unrecognized_file
    fi
    if ! mv -f -- "$tmp" "$dest"; then
        if [ -n "$saved" ] && ! move_to_free_name "$saved" "$dest"; then
            printf 'ошибка: не удалось вернуть прежний файл на место. Он сохранён под именем %s\n' "$saved" >&2
        fi
        exit 1
    fi
    if [ -n "$saved" ]; then
        printf 'Прежний файл сохранён под именем %s\n' "$saved"
    fi
}

is_release() {
    case "$1" in
        0.3.*) ;;
        *) return 1 ;;
    esac
    case "${1#0.3.}" in
        ''|*[!0123456789]*) return 1 ;;
        *) return 0 ;;
    esac
}

warn_if_downgrade() {
    if is_release "$was" && is_release "$now" && [ "${now#0.3.}" -lt "${was#0.3.}" ]; then
        printf 'предупреждение: вместо версии %s установлена более ранняя версия %s. Она может не распознать новые настройки.\n' "$was" "$now" >&2
    fi
}

warn_if_shadowed() {
    found="$(command -v naparnik || true)"
    if [ -f "$found" ] && [ "$found" != "$dest" ] && ! cmp -s -- "$found" "$dest"; then
        printf 'предупреждение: в PATH команда naparnik запускает %s. Укажите полный путь %s или поставьте каталог %s в начало PATH.\n' "$found" "$dest" "$bindir" >&2
    fi
}

mkdir -p -- "$bindir"
if [ -d "$dest" ]; then
    printf 'ошибка: путь %s занимает каталог. Выберите другой каталог установки с помощью --prefix.\n' "$dest" >&2
    exit 1
fi
was=""
if [ -f "$dest" ]; then was="$(version_of "$dest")"; fi
if [ -n "$was" ] && same_binary; then
    printf 'Уже установлено: %s (%s)\n' "$dest" "$was"
else
    # A temporary copy next to the target, then a rename: a running naparnik keeps its old file.
    tmp="$(mktemp "$bindir/.$name.XXXXXX")"
    trap 'rm -f -- "$tmp"' EXIT
    cp -- "$binary" "$tmp"
    # No `--`: BSD chmod (macOS) takes a `--` after the mode operand for a file name. The path is
    # absolute (see bindir), so it cannot start with a dash.
    chmod 755 "$tmp"
    unquarantine "$tmp"
    # The new copy must run here before it replaces anything (an archive of another architecture
    # or OS does not).
    version="$("$tmp" --version 2> /dev/null < /dev/null)" || version=""
    case "$version" in
        "naparnik "*) ;;
        *)
            printf 'ошибка: %s не запускается на этом компьютере (%s %s): нужен архив для этой системы (QUICKSTART.txt или README.md, раздел "Установка"); ничего не изменено\n' \
                "$binary" "$(uname -s)" "$(uname -m)" >&2
            exit 1
            ;;
    esac
    install_checked_copy
    trap - EXIT
    printf 'Установлено: %s (%s)\n' "$dest" "$version"
    now="$(version_of "$dest")"
    if [ -n "$was" ] && [ "$was" = "$now" ]; then
        printf 'Версия %s уже была установлена, файл заменён.\n' "$now"
    elif [ -n "$was" ]; then
        printf 'Обновлено: %s -> %s\n' "$was" "$now"
        warn_if_downgrade
    fi
fi
unquarantine "$dest"
warn_if_shadowed

case ":${PATH:-}:" in
    *":$bindir:"*) ;;
    *)
        printf 'Каталога %s нет в PATH. Добавьте в профиль оболочки (~/.bashrc, ~/.zshrc или ~/.profile) строку:\n' "$bindir"
        # shellcheck disable=SC2016 # $PATH is for the user's profile, not for this script
        case "${SHELL:-}" in
            */fish) printf '    fish_add_path "%s"\n' "$bindir" ;;
            *) printf '    export PATH="%s:$PATH"\n' "$bindir" ;;
        esac
        printf 'и откройте новое окно терминала. До этого программа запускается по полному пути: %s\n' "$dest"
        ;;
esac

# What to say when a key is already there; nothing otherwise. Only whether the file exists is asked
# (it is never opened), and no value of a variable is printed. The places are those of the program
# (crates/naparnik-core/src/config), except `api_key_file` of config.toml: that file is not read.
saved_key_note() {
    case "${NAPARNIK_API_KEY:-}" in
        *[![:space:]]*)
            echo 'Ключ задан в переменной NAPARNIK_API_KEY.'
            return 0
            ;;
    esac
    # The program takes XDG_CONFIG_HOME only when it is an absolute path, and not on macOS.
    case "$(uname -s):${XDG_CONFIG_HOME:-}" in
        Darwin:*) config_dir="$HOME/Library/Application Support/naparnik" ;;
        *:/*) config_dir="$XDG_CONFIG_HOME/naparnik" ;;
        *) config_dir="$HOME/.config/naparnik" ;;
    esac
    case "${NAPARNIK_CONFIG_DIR:-}" in
        *[![:space:]]*) config_dir="$NAPARNIK_CONFIG_DIR" ;;
    esac
    key_file="$config_dir/api_key"
    case "${NAPARNIK_API_KEY_FILE:-}" in
        *[![:space:]]*) key_file="$NAPARNIK_API_KEY_FILE" ;;
    esac
    if [ -f "$key_file" ]; then
        echo 'Ключ уже сохранён.'
    fi
}

key_note="$(saved_key_note)"
echo
if [ -n "$key_note" ]; then
    printf '%s\n' "$key_note"
    echo 'Дальше: naparnik в каталоге проекта.'
else
    # Every user has an own API key: none is shipped. The same lines as
    # KEY_HELP in crates/naparnik-core/src/text.rs (checked by crates/naparnik-cli/tests/install_sh.rs).
    echo 'Сохраните ключ командой naparnik login или задайте переменную NAPARNIK_API_KEY.'
    echo 'Ключ у каждого пользователя свой: получите его на portal.1c.ru, раздел "Ключи доступа".'
    echo 'Тариф: code.1c.ai/tokens.'
    echo
    echo 'Дальше: naparnik login (ввести ключ), naparnik doctor (проверка), затем naparnik в каталоге проекта.'
fi
# Ubuntu 24.04: AppArmor forbids user namespaces to programs without a profile, and bwrap has none there.
userns_restricted() {
    [ "$(cat /proc/sys/kernel/apparmor_restrict_unprivileged_userns 2> /dev/null)" = 1 ] &&
        ! bwrap --ro-bind / / --unshare-all true > /dev/null 2>&1
}
if [ "$(uname -s)" = "Linux" ]; then
    if ! command -v bwrap > /dev/null 2>&1; then
        echo 'Для песочницы команд нужен bubblewrap: sudo apt install bubblewrap (или sudo dnf install bubblewrap).'
        echo 'После установки bubblewrap выполните naparnik doctor и проверьте строку "Песочница команд".'
    elif userns_restricted; then
        echo 'AppArmor на этом компьютере не даёт bubblewrap запуститься: команды модели пойдут без изоляции.'
        echo 'Снять запрет (для всей системы, до перезагрузки):'
        echo '    sudo sysctl -w kernel.apparmor_restrict_unprivileged_userns=0'
        echo 'Проверка: naparnik doctor, строка "Песочница команд". Подробности: README.md, "Песочница команд".'
    fi
fi
