# Security Policy

## Reporting a vulnerability

Please report security vulnerabilities in the LEDTransit maps, their firmware
or the LEDTransit services privately, not in a public issue:

- **GitHub:** [report a vulnerability](https://github.com/ledtransit/fw-ledtransit-map/security/advisories/new)
  (private security advisory)
- **Email:** [info@ledtransit.com](mailto:info@ledtransit.com), subject
  "Security"

Please include the affected firmware version (shown in the Control Center at
[app.ledtransit.com](https://app.ledtransit.com)), the steps to reproduce, and
the impact you expect. Reports in English or German are welcome.

**What to expect:**
- **Confirmation:** within 3 working days.
- **Assessment:** within 14 days.
- **Fix:** we fix confirmed vulnerabilities as fast as their severity calls
  for, and agree a disclosure date with you. Credit in the release notes is
  yours if you want it.
- **Actively exploited vulnerabilities:** we report them to the authorities
  as the EU Cyber Resilience Act requires.

## Supported versions

Security fixes are released as new firmware versions. Maps install them over
the air (OTA) automatically, unless the owner turned automatic updates off in
the Control Center; then the update can be started in the Control Center or by
holding the ▼ button on the map for 2 seconds.

| Version | Supported |
|---|---|
| Latest release | ✓ |
| Older releases | Update to the latest release |

We aim to provide updates for at least 10 years from the purchase of a map.

## Scope

- **In scope:**
  - this firmware
  - the over-the-air update process
  - the setup (provisioning) process
  - the connection to the LEDTransit servers
  - the Control Center at app.ledtransit.com
  - the update server at updates.ledtransit.com
- **Out of scope:** attacks that need physical access to a map, as long as
  they don't affect other maps. Owners may install their own firmware (see
  the README), so the debug interface is open on purpose, and secure boot and
  flash encryption aren't enabled.

### Known limitations

These are by design, documented in
[WIFI_PROVISIONING.md](docs/WIFI_PROVISIONING.md#limitations):

- **The setup network is open:** during setup, someone within WiFi range can
  read the WiFi password sent to the map, or claim the map first. It only
  opens when setup mode is started, and it closes after setup or 15 minutes
  without use. A button press on the map opens it again.
- **WiFi credentials are stored unencrypted** in the map's flash. A factory
  reset erases them: hold ▼ while plugging in the power cable, then for
  another 5 seconds.

## Security design

- **Secure updates:** signed firmware images, verified before and after
  download, no downgrades, automatic rollback. See
  [SECURE_OTA.md](docs/SECURE_OTA.md).
- **Device keys:** per-device keys in read-protected eFuses; the map
  authenticates with them, without stored passwords. See
  [WIFI_PROVISIONING.md](docs/WIFI_PROVISIONING.md#claiming).
- **Protocol:** TLS-only connections to the LEDTransit servers. See
  [CLIENT_PROTOCOL.md](docs/CLIENT_PROTOCOL.md).
