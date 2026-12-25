#!/bin/bash
# The Ouroboros suite for macOS: one .pkg with every app and its plugins, each of which can be
# left out in the installer.
#   packaging/suite/build-pkg.sh Apple-Silicon|Intel VERSION
# Expects build/suite/<key>.zip or .dmg for each app (packaging/suite/fetch.py).
#
# The apps and plugins are used exactly as their own releases have them, signature included.
# These GitHub secrets sign and notarize the installer itself:
#   APPLE_INSTALLER_P12        base64 of the "Developer ID Installer" certificate (.p12)
#   APPLE_INSTALLER_PASSWORD   the .p12's export password
#   APPLE_INSTALLER_IDENTITY   "Developer ID Installer: Your Name (TEAMID)"
#   APPLE_ID, APPLE_TEAM_ID, APPLE_APP_PASSWORD   for Apple's notary service
set -euo pipefail
arch="$1"; version="$2"
here="$(cd "$(dirname "$0")" && pwd)"; root="$(cd "$here/../.." && pwd)"
in="$root/build/suite"; work="$root/build/pkg"; mkdir -p "$root/dist"
rm -rf "$work"; mkdir -p "$work/pkgs" "$work/res"
case "$arch" in Apple-Silicon) host=arm64 ;; Intel) host=x86_64 ;; *) echo "which Mac?"; exit 1 ;; esac

make_pkg() {     # folder, identifier, version, file
    pkgbuild --analyze --root "$1" "$work/c.plist" >/dev/null
    # always install in the usual place, even if there's another copy somewhere on the Mac
    n=0; while /usr/libexec/PlistBuddy -c "Set :$n:BundleIsRelocatable false" "$work/c.plist" 2>/dev/null; do n=$((n + 1)); done
    pkgbuild --quiet --root "$1" --component-plist "$work/c.plist" --identifier "$2" --version "$3" \
        --install-location / "$work/pkgs/$4"
}

python3 -c "
import json
v = json.load(open('$in/versions.json'))
for a in json.load(open('$here/apps.json')):
    print(a['key'], v[a['key']], int(a['plugins']), a['name'], sep='|')" > "$work/apps"

while IFS='|' read -r key ver plugins name; do
    src="$work/src/$key"; mkdir -p "$src"
    if [ -f "$in/$key.zip" ]; then
        ditto -x -k "$in/$key.zip" "$src"
    else
        hdiutil attach -quiet -nobrowse -readonly -mountpoint "$work/mnt" "$in/$key.dmg"
        find "$work/mnt" -maxdepth 2 \( -name "*.app" -o -name "*.clap" -o -name "*.vst3" \) -not -type l \
            -exec sh -c 'ditto "$1" "$2/$(basename "$1")"' _ {} "$src" \;
        hdiutil detach -quiet "$work/mnt" -force
    fi
    app="$(find "$src" -maxdepth 3 -name "$name.app" -not -path "*.app/*" | head -1)"
    [ -n "$app" ] || { echo "$key has no $name.app"; exit 1; }
    mkdir -p "$work/root/$key/Applications"
    ditto "$app" "$work/root/$key/Applications/$name.app"
    make_pkg "$work/root/$key" "net.williammaitland.suite.$key" "$ver" "$key.pkg"
    if [ "$plugins" = 1 ]; then
        p="$work/root/$key-plugins/Library/Audio/Plug-Ins"; mkdir -p "$p/CLAP" "$p/VST3"
        clap="$(find "$src" -maxdepth 3 -name "*.clap" | head -1)"; vst3="$(find "$src" -maxdepth 3 -name "*.vst3" | head -1)"
        [ -n "$clap" ] && [ -n "$vst3" ] || { echo "$key has no plugins"; exit 1; }
        ditto "$clap" "$p/CLAP/$(basename "$clap")"; ditto "$vst3" "$p/VST3/$(basename "$vst3")"
        make_pkg "$work/root/$key-plugins" "net.williammaitland.suite.$key.plugins" "$ver" "$key-plugins.pkg"
    fi
    echo "$name $ver"
done < "$work/apps"

HOST="$host" VERSION="$version" WORK="$work" python3 - "$here/apps.json" <<'PY'
import json, os, sys
from xml.sax.saxutils import quoteattr as q
apps = json.load(open(sys.argv[1])); w = os.environ["WORK"]
out = ['<?xml version="1.0" encoding="utf-8"?>', '<installer-gui-script minSpecVersion="2">',
       '<title>Ouroboros suite</title>', '<welcome file="welcome.html"/>', '<conclusion file="conclusion.html"/>',
       f'<options customize="always" require-scripts="false" hostArchitectures="{os.environ["HOST"]}"/>',
       '<domains enable_localSystem="true"/>', '<os-version min="12.0"/>', "<choices-outline>"]
for a in apps:
    sub = f'<line choice="{a["key"]}-plugins"/>' if a["plugins"] else ""
    out.append(f'<line choice="{a["key"]}">{sub}</line>')
out.append("</choices-outline>")
for a in apps:
    k = a["key"]
    out.append(f'<choice id="{k}" title={q(a["name"])} description={q(a["about"])}><pkg-ref id="net.williammaitland.suite.{k}"/></choice>')
    out.append(f'<pkg-ref id="net.williammaitland.suite.{k}">{k}.pkg</pkg-ref>')
    if a["plugins"]:
        out.append(f'<choice id="{k}-plugins" title="CLAP and VST3 plugins" description="For your DAW">'
                   f'<pkg-ref id="net.williammaitland.suite.{k}.plugins"/></choice>')
        out.append(f'<pkg-ref id="net.williammaitland.suite.{k}.plugins">{k}-plugins.pkg</pkg-ref>')
out.append("</installer-gui-script>")
open(w + "/Distribution.xml", "w").write("\n".join(out))
html = '<!doctype html><meta charset="utf-8"><body style="font: 13px -apple-system">{}</body>'
open(w + "/res/welcome.html", "w").write(html.format(
    f'<p><b>The Ouroboros suite {os.environ["VERSION"]}</b></p><p>This installs these apps, with their plugins for your DAW:</p><ul>'
    + "".join(f"<li><b>{a['name']}</b>: {a['about']}</li>" for a in apps)
    + "</ul><p>You can leave any of them out in the next steps. Each app is updated and removed on its own.</p>"))
open(w + "/res/conclusion.html", "w").write(html.format(
    "<p>The apps are in your Applications folder. Plugins show up in your DAW after it scans for new ones.</p>"
    "<p>To remove an app, drag it to the Trash. Its plugins are in /Library/Audio/Plug-Ins.</p>"))
PY

pkg="$root/dist/Ouroboros-Suite-$version-macOS-$arch.pkg"
productbuild --distribution "$work/Distribution.xml" --package-path "$work/pkgs" --resources "$work/res" "$work/unsigned.pkg"

if [ -z "${APPLE_INSTALLER_P12:-}" ]; then
    echo "No installer certificate: the package isn't signed"
    mv "$work/unsigned.pkg" "$pkg"
else
    for v in APPLE_INSTALLER_PASSWORD APPLE_INSTALLER_IDENTITY APPLE_ID APPLE_TEAM_ID APPLE_APP_PASSWORD; do
        [ -n "${!v:-}" ] || { echo "::error::APPLE_INSTALLER_P12 is set but $v is missing"; exit 1; }
    done
    tmp="$(mktemp -d)"; kc="$tmp/suite.keychain-db"; kcp="$(uuidgen)"
    trap 'security delete-keychain "$kc" 2>/dev/null || true; rm -rf "$tmp"' EXIT
    echo "$APPLE_INSTALLER_P12" | base64 --decode > "$tmp/cert.p12"
    security create-keychain -p "$kcp" "$kc"
    security set-keychain-settings -lut 21600 "$kc"
    security unlock-keychain -p "$kcp" "$kc"
    security import "$tmp/cert.p12" -P "$APPLE_INSTALLER_PASSWORD" -A -t cert -f pkcs12 -k "$kc"
    security set-key-partition-list -S apple-tool:,apple: -k "$kcp" "$kc" >/dev/null
    security list-keychains -d user -s "$kc" $(security list-keychains -d user | tr -d '"')
    productsign --keychain "$kc" --timestamp --sign "$APPLE_INSTALLER_IDENTITY" "$work/unsigned.pkg" "$pkg"
    xcrun notarytool submit "$pkg" --apple-id "$APPLE_ID" --team-id "$APPLE_TEAM_ID" --password "$APPLE_APP_PASSWORD" --wait
    xcrun stapler staple "$pkg"
fi
ls -la "$pkg"
