#!/usr/bin/env bash
# Writes the Sparkle appcast of one release to stdout:
#   appcast.sh <dmg> <version> <build> <download-url> <release-page-url> [notes.html]
# The DMG is signed with sparkle.sh sign (the key from $SPARKLE_ED_PRIVATE_KEY or the Keychain).
# The appcast is uploaded with the release, so SUFeedURL (…/releases/latest/download/appcast.xml)
# always lists the latest one.
set -euo pipefail
dmg=$1 version=$2 build=$3 url=$4 page=$5 notes=${6:-}
here=$(cd "$(dirname "$0")" && pwd)
signature=$("$here/sparkle.sh" sign "$dmg")
minimum=$(/usr/libexec/PlistBuddy -c "Print :LSMinimumSystemVersion" "$here/Info.plist")
date=$(LC_ALL=C date -u "+%a, %d %b %Y %H:%M:%S +0000")
description="<p><a href=\"$page\">Release notes</a></p>"
[ -n "$notes" ] && description=$(cat "$notes")

cat <<EOF
<?xml version="1.0" encoding="utf-8"?>
<rss version="2.0" xmlns:sparkle="http://www.andymatuschak.org/xml-namespaces/sparkle">
  <channel>
    <title>Claumaleon</title>
    <link>$page</link>
    <item>
      <title>Claumaleon $version</title>
      <pubDate>$date</pubDate>
      <sparkle:version>$build</sparkle:version>
      <sparkle:shortVersionString>$version</sparkle:shortVersionString>
      <sparkle:minimumSystemVersion>$minimum</sparkle:minimumSystemVersion>
      <link>$page</link>
      <description><![CDATA[$description]]></description>
      <enclosure url="$url" type="application/octet-stream" $signature />
    </item>
  </channel>
</rss>
EOF
