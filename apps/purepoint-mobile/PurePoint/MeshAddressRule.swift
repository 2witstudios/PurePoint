/// The LANP address rule (LANP-1) the shared mesh models check endpoints with
/// (`purepoint-macos/Models/MeshInvite.swift`). The iPhone app holds it as `ConnectionAddress`; the
/// macOS and iPad app maps the same name to `PiConnectionAddress`
/// (`purepoint-macos/Models/MeshAddressRule+Desktop.swift`). Both are checked against
/// `address-rule/vectors.json`.
typealias MeshAddressRule = ConnectionAddress
