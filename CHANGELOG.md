# Changelog / Historique

## 0.7.1 — 2026-12-21 — Sécurité / Security

**Français**

- Connexions chiffrées (synchronisation Nextcloud / WebDAV / Joplin et mise à jour automatique) : le fournisseur cryptographique de rustls passe de `ring` à `aws-lc-rs`, qui ajoute l'échange de clés post-quantique hybride X25519MLKEM768 avec les serveurs qui le proposent (protection contre l'enregistrement aujourd'hui pour un déchiffrement futur). Aucun changement pour les données ni les réglages.
- Mises à jour mineures des dépendances (groupe minor-and-patch).

### English

- Encrypted connections (Nextcloud / WebDAV / Joplin sync and automatic updates): rustls' crypto provider moves from `ring` to `aws-lc-rs`, adding hybrid post-quantum key exchange X25519MLKEM768 with servers that offer it (protection against harvest-now-decrypt-later). No change to data or settings.
- Minor dependency updates (minor-and-patch group).

## 0.7.0 — 2026-12-12 — Mise à jour automatique

**Français**

- Mise à jour automatique signée : recherche 10 s après le déverrouillage du carnet puis toutes les 24 h, bandeau « Version X disponible » avec les nouveautés, « Installer » / « Plus tard », réglage « Rechercher les mises à jour automatiquement » (Paramètres) et bouton « Rechercher maintenant ». L'installateur est téléchargé dans le dossier privé de l'application, sa signature minisign (clé publique intégrée, liée au nom du fichier et à la version) est vérifiée, puis il est lancé en silencieux (`/VERYSILENT /SUPPRESSMSGBOXES /NORESTART /RELAUNCH=1`) ; Carnet de notes se ferme (brouillon enregistré), est remplacé en gardant le profil chiffré, et se relance. Seule connexion ajoutée : GitHub.
- La publication d'une version signe l'installateur en CI (`…-Setup.exe.sig`).
- Dernière installation manuelle : cette version est la première à contenir la mise à jour automatique.

### English

- Signed automatic updates: check 10 s after the notebook is unlocked then every 24 h, a "Version X available" banner with release notes, "Install" / "Later", a "Check for updates automatically" setting (Settings) and a "Check now" button. The installer is downloaded to the app's private folder, its minisign signature (embedded public key, bound to the file name and version) is verified, then it is run silently (`/VERYSILENT /SUPPRESSMSGBOXES /NORESTART /RELAUNCH=1`); Carnet de notes closes (draft saved), is replaced keeping the encrypted profile, and restarts. The only added connection is GitHub.
- Publishing a release now signs the installer in CI (`…-Setup.exe.sig`).
- Last manual install: this is the first version containing automatic updates.

## 0.6.1 — 2026-12-11 — Sécurité / Security

- `serde_json` 1.0.157 : corrige RUSTSEC-2026-0649, RUSTSEC-2026-0650 et RUSTSEC-2026-0659 (lecture de JSON non fiable). `serde` 1.0.230 (la 1.0.229 a été retirée). Aucune nouvelle fonctionnalité.
- `serde_json` 1.0.157: fixes RUSTSEC-2026-0649, RUSTSEC-2026-0650 and RUSTSEC-2026-0659 (untrusted JSON parsing). `serde` 1.0.230 (1.0.229 was yanked). No new features.

## 0.6.0 — 2026-12-03 (development / développement)

Français : mises à jour des dépendances (eframe/egui 0.38, egui_commonmark 0.27, keyring 4 via keyring-core, base64 0.23, url 2.5.9 corrigeant RUSTSEC-2026-0592). `chrono` (non maintenu) est remplacé par `jiff` et `fs2` par le verrou de fichier de la bibliothèque standard ; les formats de dates (Joplin, ISO 8601) sont inchangés et couverts par des tests. Les clés déjà enregistrées dans le trousseau restent lisibles (mêmes noms de service et de compte). Les métadonnées JSON reçues d'un serveur ou d'un fichier JEX sont désormais bornées (taille, nombre de clés).

English: dependency updates (eframe/egui 0.38, egui_commonmark 0.27, keyring 4 through keyring-core, base64 0.23, url 2.5.9 fixing RUSTSEC-2026-0592). Unmaintained `chrono` is replaced by `jiff` and `fs2` by the standard library file lock; date formats (Joplin, ISO 8601) are unchanged and covered by tests. Keys already stored in the OS credential store stay readable (same service and account names). JSON metadata received from a server or a JEX file is now bounded (size, key count).

Français : **recherche plein texte** dans les carnets chiffrés (index SQLite FTS5 stocké dans la base SQLCipher, donc chiffré) : titres et contenus, insensible à la casse et aux accents, préfixes, chinois/japonais caractère par caractère, résultats classés par pertinence avec mise en évidence et extrait, index tenu à jour en temps constant (même ligne que la note, sans parcours : l'import et la première synchronisation de dizaines de milliers de notes restent linéaires) à chaque modification, import et synchronisation, reconstruit automatiquement (marqueur de version et compteur de modifications dans la base) pour les bases existantes, restaurées ou modifiées par une ancienne version ; si l'index est inutilisable, le carnet s'ouvre quand même et la recherche devient littérale. **Synchronisation WebDAV** : tests de bout en bout contre un vrai serveur WebDAV lancé par les tests (création, modification, suppression, conflits, coupure de connexion pendant l'envoi ou réponse perdue, hors ligne, annulation, éléments corrompus, noms Unicode, pièces jointes de 31 Mio) ; correctif : le délai fixe de 15 s empêchait de synchroniser les grosses pièces jointes sur une liaison lente (délai maintenant proportionnel à la taille). Les horodatages distants hors plage (au-delà de l'an 9999) sont ramenés dans la plage au lieu de faire échouer la synchronisation, et l'échéance 9999-12-31 est acceptée.

English: **full-text search** in encrypted notebooks (SQLite FTS5 index stored inside the SQLCipher database, hence encrypted): titles and contents, case- and accent-insensitive, prefix matching, Chinese/Japanese per character, results ranked by relevance with highlighting and an excerpt, index kept current in constant time (same row id as the note, no scan: importing or first-syncing tens of thousands of notes stays linear) on edits, imports and sync, rebuilt automatically (version marker and change counter stored in the database) for existing, restored or older-version-modified databases; if the index is unusable the notebook still opens and search falls back to a literal match. **WebDAV sync**: end-to-end tests against a real WebDAV server started by the tests (create, modify, delete, conflicts, connection dropped during upload or lost response, offline, cancellation, corrupted items, Unicode names, 31 MiB attachments); fix: the flat 15 s timeout made large attachments impossible to sync on a slow link (timeout now scales with size). Out-of-range remote timestamps (beyond year 9999) are clamped instead of failing the whole sync, and the 9999-12-31 due date is accepted.

## 0.5.0 — 2026-11-11 (development / développement)

Français : **chiffrement de bout en bout (E2EE) compatible Joplin.** Avec le mot de passe maître, Carnet lit et écrit les cibles Nextcloud/WebDAV et Joplin Server chiffrées : clés maîtresses KeyV1 (AES-256-GCM, PBKDF2-SHA512 220 000 itérations) et SJCL4, notes en StringV1 et pièces jointes en FileV1, lecture des anciens formats SJCL AES-CCM ; OCB2, obsolète, est refusé. Une cible vide peut être créée chiffrée. Vérifié dans les deux sens avec le client officiel Joplin CLI 3.7.1 (notes de plus de 64 Ko, caractères internationaux, étiquettes, pièces jointes, mauvais mot de passe refusé). Les notes HTML de Joplin sont désormais conservées, synchronisées et affichées en aperçu texte sûr. Les éléments des carnets partagés via Joplin Server ne bloquent plus la synchronisation et gardent leur partage. Distribution par **installateur Windows** (par utilisateur, désinstallation propre qui conserve les données) à la place du ZIP. Correctif : les pièces jointes ajoutées dans Carnet ont désormais une date de création.

English: **Joplin-compatible end-to-end encryption (E2EE).** With the master password, Carnet reads and writes encrypted Nextcloud/WebDAV and Joplin Server targets: KeyV1 (AES-256-GCM, PBKDF2-SHA512, 220,000 iterations) and SJCL4 master keys, StringV1 items and FileV1 attachments, plus legacy SJCL AES-CCM reading; deprecated OCB2 is refused. An empty target can be created encrypted. Verified both ways with the official Joplin CLI 3.7.1 (notes over 64 KB, international text, tags, attachments, wrong password refused). Joplin HTML notes are now kept, synced and shown as a safe plain-text preview. Items from notebooks shared through Joplin Server no longer block sync and keep their share. Distributed as a **Windows installer** (per user, clean uninstall that keeps data) instead of a ZIP. Fix: attachments added in Carnet now carry creation times.

## 0.4.1 — 2026-11-09 (development / développement)

Français : les synchronisations WebDAV et Joplin Server prennent désormais un verrou SYNC partagé, comme le client officiel, et respectent les verrous EXCLUSIVE réservés aux migrations. Sur WebDAV, la durée de vie du verrou est contrôlée avec la date de modification du serveur et un verrou perdu ou expiré arrête la synchronisation. Essais isolés avec Nextcloud 35.0.2, Joplin Server 3.7.1 et le client officiel Joplin CLI 3.7.1 dans les deux sens pour les carnets et notes Markdown sans E2EE. Le chiffrement E2EE Joplin, le partage et la parité totale restent à porter.

English: WebDAV and Joplin Server now acquire shared SYNC locks and respect EXCLUSIVE migration locks. DAV lock expiry is checked using the server's file modification time; a lost or expired lock stops synchronisation. Isolated interoperability checks used Nextcloud 35.0.2, Joplin Server 3.7.1 and official Joplin CLI 3.7.1 in both directions for unencrypted Markdown notebooks and notes. Joplin E2EE, sharing and full parity remain unsupported.

## 0.4.0 — 2026-11-08 (development / développement)

Français : le nom public devient **Carnet de notes**. Nouveau logo original au format vectoriel, intégré à la fenêtre et aux ressources de l’exécutable Windows, avec métadonnées éditeur `jeremdevgit`. Le nom de l’exécutable et de l’archive change ; le chemin du profil chiffré et l’identifiant du coffre système restent identiques pour retrouver les données existantes.

English: the public name is now **Carnet de notes**. An original vector logo is embedded in the window and Windows executable resources, with `jeremdevgit` publisher metadata. The executable and archive names change; the encrypted profile path and OS credential identifier remain stable so existing data stays accessible.

## 0.3.0 — 2026-11-08 (development / développement)

Français : presse-papiers système pour copier/couper/coller du texte ; connexion générique Nextcloud/WebDAV et Joplin Cloud/Server, sans adresse privée prédéfinie ; mode système par défaut avec clé locale SQLCipher aléatoire conservée dans les identifiants OS, mot de passe maître optionnel et conversion vérifiée ; sauvegarde portable avec mot de passe propre ; synchronisation après ouverture et toutes les cinq minutes tant que le coffre reste ouvert. Écritures WebDAV conditionnées par ETag, chemins/listes XML bornés, refus E2EE préservé. Tests Nextcloud 35.0.2 et Joplin Server 3.7.1 isolés.

English: native system text clipboard, generic Nextcloud/WebDAV and Joplin Cloud/Server account setup, default OS-protected local encryption key with optional master password, verified mode transitions, password-protected portable backups and five-minute sync retries while unlocked. DAV conditional ETags and bounded XML/path validation; E2EE targets remain refused. No full Joplin parity or native Windows certification is claimed.

## 0.2.0 — 2026-11-07 (development / développement)

English: mandatory SQLCipher vault, first-launch setup/unlock, legacy-profile migration, passphrase changes, manual/idle lock with encrypted recovery drafts, encrypted backup/restore, notebook move/delete preserving content, tag rename/merge/removal, trash purge, protected attachment cleanup, bounded local PNG/JPEG previews. Experimental Joplin Server sync with TLS, encrypted credential/session storage, conflict choices, transactional inbound changes and deletion fail-safes. Existing Joplin E2EE targets are refused; full Joplin parity remains unfinished.

Français : coffre SQLCipher obligatoire, création/déverrouillage au lancement, migration de l'ancien profil, changement de phrase de passe, verrouillage manuel/automatique avec brouillons de récupération chiffrés, sauvegarde/restauration chiffrée, déplacement/suppression des carnets en conservant leur contenu, renommage/fusion/suppression d'étiquettes, purge de corbeille, nettoyage protégé des pièces jointes, aperçus locaux PNG/JPEG bornés. Synchronisation Joplin Server expérimentale avec TLS, identifiants/sessions dans le coffre, choix des conflits, modifications entrantes transactionnelles et garde-fous contre les suppressions. Les cibles Joplin E2EE sont refusées ; la parité complète reste inachevée.

## 0.1.0 — 2026-11-07 (development / développement)

English: first native Rust notebook core, Liquid Glass inspired light/dark themes, eight interface languages, transactional local notes, notebooks, tags, to-dos, search, history, trash, attachments, experimental JEX and Markdown exchange, SQLite backup. Full Joplin parity, synchronization and E2EE are not implemented.

Français : premier noyau de notes Rust natif, thème inspiré de Liquid Glass clair/sombre, interface en huit langues, notes locales transactionnelles, carnets, étiquettes, tâches, recherche, historique, corbeille, pièces jointes, échanges JEX expérimentaux et Markdown, sauvegarde SQLite. La parité complète avec Joplin, la synchronisation et l'E2EE ne sont pas réalisés.
