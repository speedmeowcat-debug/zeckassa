#!/bin/sh
# Собирает браузерное демо для статического хостинга (Vercel) в папку dist/.
# Интерфейс берётся из web/ без изменений; вместо Rust-сервера запросы /api/...
# обслуживает site/demo-api.js прямо в браузере (данные — в localStorage).
set -eu
cd "$(dirname "$0")/.."
rm -rf dist
mkdir -p dist/vendor
cp web/app.css web/app.js web/i18n.js dist/
cp site/demo-api.js dist/
cp site/vendor/qrcode.js dist/vendor/
DEMO='<script src="/vendor/qrcode.js"></script><script src="/demo-api.js"></script>'
grep -q '<script src="/app.js"></script>' web/index.html
sed "s#<script src=\"/app.js\"></script>#$DEMO<script src=\"/app.js\"></script>#" web/index.html > dist/index.html
grep -q '^<script>$' web/customer.html
sed "s#^<script>\$#$DEMO<script>#" web/customer.html > dist/customer.html
echo "dist/ готова"
