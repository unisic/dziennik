#!/bin/sh
# Uruchamia Dziennik lokalnie: buduje frontend (web/dist) i startuje serwer, który podaje go razem z API.
# Ustawienia bierze z .env (wzór: .env.example). Adres: http://localhost:8080, chyba że .env ustawia BIND.
# Ctrl+C zatrzymuje serwer.
set -eu

cd "$(dirname "$0")"
die() {
  printf 'Błąd: %s\n' "$*" >&2
  exit 1
}

command -v cargo >/dev/null 2>&1 || die "nie ma cargo. Zainstaluj Rusta: https://rustup.rs"
command -v npm >/dev/null 2>&1 || die "nie ma npm. Zainstaluj Node.js 22 albo nowszy."
[ -f .env ] || die "nie ma pliku .env. Skopiuj wzór (cp .env.example .env) i uzupełnij ADMIN_EMAILS oraz SECRET_KEY."

set -a
. ./.env
set +a

# Zależności frontendu od nowa, gdy ich nie ma albo package-lock.json zmienił się od ostatniej instalacji.
if [ ! -f web/node_modules/.package-lock.json ] || [ web/package-lock.json -nt web/node_modules/.package-lock.json ]; then
  (cd web && npm ci)
fi
(cd web && npm run build)

exec cargo run --release
