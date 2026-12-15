/// The LANP address rule (LANP-1) the shared mesh models check endpoints with. The macOS and iPad
/// app holds it as `PiConnectionAddress`; the iPhone app maps the same name to its own copy
/// (`purepoint-mobile/PurePoint/MeshAddressRule.swift`). Both are checked against
/// `purepoint-mobile/address-rule/vectors.json`.
typealias MeshAddressRule = PiConnectionAddress
