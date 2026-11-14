# Orochi for iOS: privacy policy

Last updated: 2026-11-13

The Orochi iOS app is a client for an orochi daemon that you run yourself. It does not have a
server of its own.

**Data collection.** The app collects no data. It has no accounts, no analytics, no advertising,
no crash reporting and no third-party SDKs that report anything. We do not receive any information
about you or your use of the app.

**What stays on your device.** The list of hosts you add and your last selection are stored in the
app's local settings. The SSH key the app uses to log in is generated in the iPhone's Secure
Enclave, cannot be exported, is not included in backups and is deleted with the app. Trusted host
key fingerprints are stored locally.

**Face ID.** The app asks Face ID, Touch ID or your device passcode to unlock itself. This is
done by iOS on the device; the app only learns whether it succeeded, and no biometric data is
available to the app or leaves the device. The lock timeout setting is stored locally.

**Network connections.** The app connects only to the hosts you configure, over SSH, and to the
daemon through that SSH tunnel. The data it shows (tasks, transcripts, diffs) comes from your own
daemon and is displayed on your phone; it is not sent anywhere else. Demo mode runs entirely on the
device with built-in sample data.

**Children.** The app is not directed at children and collects nothing from anyone.

**Changes.** If this changes, this page and its date will be updated.

**Contact.** Open an issue on the project's repository.
