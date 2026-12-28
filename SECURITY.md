# Security

Nobody did an independent audit of flint. I tried to do things properly, but please keep this in mind.

## Reporting a problem

Please use private reporting on GitHub: Security tab of this repository, then "Report a vulnerability". Don't open a public issue for it.

## Vault

All hosts, passwords and keys are in one file, `vault.bin`.

- The data is encrypted with XChaCha20-Poly1305 using a random 32-byte key.
- This key is encrypted with your master password through Argon2id (256 MiB, 3 passes).
- The same key is also encrypted with the 24-word recovery phrase (BIP39, 256 bits). So the phrase opens the vault too, keep it safe.

When you change the master password, the data key stays the same. An old copy of `vault.bin` still opens with the old password.

Uploads and downloads that wait for the next start are in `transfers.bin` next to the vault, encrypted with a key derived from the data key, with host ids, paths and file names but no host addresses or passwords.

## Sync

Sync is optional. The server is not open source, so I can only describe what the client sends.

Your password is never sent. The server gets a key derived from it (Argon2id, then HKDF), and the encrypted data key. Every record is encrypted on your machine with XChaCha20-Poly1305 before upload.

The server can see:

- your GitHub account, device name, OS and app version
- your IP address and when you sync
- how many records you have and their sizes

The server can't read the records. But it can try to guess your password offline, with full Argon2id cost for each try, so please use a long one. It can also give you an old version of a record and the app will not notice.

## Teams

Each account has an Ed25519 key for signing and an X25519 key for encryption. The list of team members is signed by the owner or an admin, and every device checks the signatures itself and does not just trust the server.

Each team vault has its own key. It is sent to every member encrypted with their X25519 key. When someone is removed, the vault gets a new key and all records are encrypted again.

The second part of an invite link (after `#`) is never sent to the server.

The server can see the team name, members, their roles and vault names.

What a removed member already downloaded stays on their device. Change the passwords of the hosts after you remove someone.

## Updates

The app checks for a new version on `flint.mouse.pw`. You can turn it off in settings. When you press Update, it downloads the file to your Downloads folder, puts the new version in place of the old one and restarts.

Every build is signed with my Ed25519 key, and the public half is inside the app. The signature covers the platform, the version and the SHA-256 of the file. The app does not offer a build without a valid signature, and does not install a file with another size or hash. So someone who takes over the server can't push their own build. On macOS the app also checks that the new version has my Apple developer signature.

The first download from the site is not checked this way. The macOS build is signed and notarized, so macOS checks it. The Windows build has no Windows code signature, so Windows shows a warning.

## Known problems

- The vault does not lock by itself until you turn it on in settings. It can lock after some time without keys or mouse, and when the computer sleeps. Unsaved changes hold the lock back for a while.
- Open sessions keep passwords and keys in memory to reconnect, also when the vault is locked. Close the tab to drop them.
- Only the vault key is wiped from memory on lock. Other secrets are freed but not zeroed.
- The key of `transfers.bin` and the paths and file names of the transfers in it stay in memory after a lock, so that they can be saved when you quit from the lock screen.
- The log file is plain text and has host names and user names in it.
- Recordings of server sessions are plain text files without encryption, with everything the servers print. They are off by default, and flint does not delete old ones.
- Remote files you open or drag out are saved in a cache folder without encryption. Small files from folders you open are also copied there, so drag and drop is fast.
- Host keys are trusted on first connect. Hosts from `~/.ssh/known_hosts` are accepted without asking.
- A port forward on localhost is open for every program on your machine.
- On Windows the vault file has no special permissions.
