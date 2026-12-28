#!/bin/bash
# Can the next build of PurePoint read what this one put into the keychain?
#
# It makes two small programs, signs both with your "Developer ID Application"
# certificate, and lets the second use what the first one stored: the made-up
# value below, in a keychain that this script makes and deletes again.
# It lists and reads nothing of yours, and sends nothing anywhere.
#
# Run it in Terminal on the Mac itself, not over SSH. macOS may ask, once for
# each program, whether "codesign" may use your certificate's key, with your
# login password. Press "Allow", not "Always Allow". No other window should come
# up. "no identity found" only means that this Mac doesn't have the certificate.
#
#   bash two-builds.sh                 (with several such certificates, name one:
#   bash two-builds.sh "Developer ID Application: … (TEAM)")
set -u
sign_as=${1:-Developer ID Application}

work=$(mktemp -d) || exit 1
# macOS protects a keychain by its maker's team only in a folder of this name.
mkdir -p "$work/Library/Keychains"
keychain="$work/Library/Keychains/trial.keychain-db"
clean_up() {
  security delete-keychain "$keychain" 2>/dev/null
  rm -rf "$work"
}
trap clean_up EXIT

# The program: "store", "read" or "delete" one entry, as PurePoint does it.
cat > "$work/program.swift" <<'SWIFT'
import Foundation
import Security

SecKeychainSetUserInteractionAllowed(false) // Refuse instead of asking.
let (act, path, value) = (CommandLine.arguments[1], CommandLine.arguments[2], CommandLine.arguments[3])
var keychain: SecKeychain?
SecKeychainOpen(path, &keychain)
let entry: [CFString: Any] = [
    kSecClass: kSecClassGenericPassword, kSecAttrService: "PurePoint trial", kSecAttrAccount: "made-up",
]
let find = entry.merging([kSecMatchSearchList: [keychain!]]) { $1 }
var status: OSStatus
switch act {
case "store":
    let new = [kSecValueData: Data(value.utf8)]
    status = SecItemAdd(entry.merging(new) { $1 }.merging([kSecUseKeychain: keychain!]) { $1 } as CFDictionary, nil)
    if status == errSecDuplicateItem { status = SecItemUpdate(find as CFDictionary, new as CFDictionary) }
case "read":
    var found: CFTypeRef?
    status = SecItemCopyMatching(find.merging([kSecReturnData: true]) { $1 } as CFDictionary, &found)
    if status == errSecSuccess, found as? Data != Data(value.utf8) { status = errSecDecode }
default:
    status = SecItemDelete(find as CFDictionary)
}
if status != errSecSuccess { print("      macOS says \(status): \(SecCopyErrorMessageString(status, nil) ?? "" as CFString)") }
exit(status == errSecSuccess ? 0 : 1)
SWIFT

# Two builds that differ, as two versions do, under one name.
for build in first second; do
  { cat "$work/program.swift"; echo "let thisBuild = \"$build\""; } > "$work/main.swift"
  xcrun swiftc -suppress-warnings -Onone "$work/main.swift" -o "$work/$build" || exit 1
done
cp "$work/second" "$work/stranger"
for build in first second; do
  codesign --force --sign "$sign_as" --identifier purepoint-trial \
    --options runtime --timestamp=none "$work/$build" || exit 1
done
codesign --force --sign - --identifier purepoint-trial "$work/stranger" || exit 1

security create-keychain -p made-up "$keychain" || exit 1

failed=0
step() { # step <what it shows> <yes or no is right> <program> <act> <value>
  local said=no
  "$work/$3" "$4" "$keychain" "$5" && said=yes
  if [ "$said" = "$2" ]; then echo "right  $said  $1"; else echo "WRONG  $said  $1"; failed=1; fi
}
echo
step "The first build stores a value"                    yes first    store  value-1
step "The first build reads it"                          yes first    read   value-1
step "A program that somebody else signed reads it"      no  stranger read   value-1
step "The second build reads what the first one stored"  yes second   read   value-1
step "The second build replaces it"                      yes second   store  value-2
step "The second build reads its own"                    yes second   read   value-2
step "The first build reads that (going back)"           yes first    read   value-2
# Whether macOS keeps this keychain's entries for one team, as in the login
# keychain. Without that, the answers above would prove nothing.
kept_for=$(security dump-keychain -a "$keychain" |
  awk '/authorizations.*partition_id/ { here = 1 } here && /description:/ { print $2; exit }')
case $kept_for in
  teamid:*) echo "right  yes  The entry is kept for the signer's team ($kept_for)" ;;
  *) echo "WRONG  no  The entry is kept for the signer's team (${kept_for:-nobody})"; failed=1 ;;
esac
step "The second build deletes it"                       yes second   delete -
echo
if [ $failed = 0 ]; then echo "YES: an update keeps the keys."; else echo "NO: please send all of the above."; fi
