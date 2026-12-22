# Rose Portal — client desktop natif

Ce client Rust/Bevy dérive de [rose-offline-client](https://github.com/exjam/rose-offline-client). Il vise la parité avec RoseBrowser, sans Tauri ni WebView, et utilise les crates du **fork `rose-offline` voisin**. Il n’embarque pas le serveur : les comptes, les personnages et les règles de jeu restent sur le même serveur Rust. Aucune migration des comptes n’est nécessaire.

## Essayer en local

Prérequis : Rust/Cargo, les trois dossiers `rose-offline-client/`, `rose-offline/` et `rosebrowser/` côte à côte, et les assets extraits dans `rosebrowser/client/data/`. Pas de Node.js ni de `TRose.exe` pour lancer le natif. Sous Linux, la compilation nécessite aussi les paquets de développement ALSA et udev (`libasound2-dev`, `libudev-dev` sur Ubuntu).

Depuis `rose-offline-client/` :

```sh
# Contrôle des catalogues et index de modèles, sans serveur ni fenêtre
cargo run --locked -- --data-path ../rosebrowser/client/data --check-assets

# Démarrage du client
cargo run --locked -- --data-path ../rosebrowser/client/data
```

Lancer séparément le [serveur de jeu Rust](../README.md#1-serveur-de-jeu-rust), puis utiliser un compte de test existant. Le client se connecte par défaut en TCP à `127.0.0.1:29000`. `--ip` accepte aussi un nom d’hôte ou une adresse IPv6 et `--port` change le port du login. Par exemple, pour un serveur lié à `::1`, passer `--ip ::1`.

Le client lit les mêmes catalogues JSON que le web et le serveur pour les objets, PNJ, compétences, quêtes, chaînes, etc. Les catalogues visuels de RoseBrowser fournissent notamment les zones, effets et ciels. `--shared-catalogs` et `--client-catalogs` remplacent respectivement `../rose-offline/rose-data-json/content` et `../rosebrowser/content` ; les chemins relatifs sont résolus depuis le répertoire courant. `--data-idx` reste possible pour le VFS, mais les données originales seules ne remplacent pas les catalogues ni les assets ajoutés par RoseBrowser.

Les icônes iROSE utilisent toujours `ITEM1.TSI`. Pour les objets ajoutés, le natif charge aussi `ICON15.png` et les planches suivantes depuis `rosebrowser/client/img/icons/`, à côté du dossier `content/`. Si les planches sont installées ailleurs, indiquer leur dossier avec `item_icon_sheets` dans la section `[filesystem]` de `config.toml`.

Dans `Options → Graphics → Resolution`, le mode fenêtré conserve les tailles courantes en 4:3, 16:9, 16:10 et ultralarge, ainsi que les tailles du moniteur qui tiennent sur l’écran. Sur Retina, ces dimensions sont en points. Le plein écran sans bordure utilise la taille de l’écran ; `Render quality` règle indépendamment la résolution du monde 3D, sans redimensionner la fenêtre ni l’interface.

Les onglets `Gameplay`, `Graphics` et `Sound` reprennent les réglages de RoseBrowser. Les raccourcis personnalisés et les préférences natives existants restent lus depuis `config.toml`. Le thème `Classic` ou `Modern` s’applique aux panneaux portés en RmlUi et au bandeau d’annonces, y compris dans le client egui pour ce dernier. En arrière-plan, le natif réduit la fréquence des mises à jour sans couper la connexion. La distance d’affichage modifie le rendu, pas le chargement des zones. `Account` affiche le compte connecté ; l’inscription des invités reste réservée au web. `About` affiche la version du client natif, qui n’a pas de cache navigateur à vider.

## Interface native RmlUi (Modern et Classic)

Avec **RmlUi 6.2**, le client reprend les thèmes Modern et Classic en mode clavier/souris : HUD joueur/cible/invocations, effets d’état, suivi et journal des quêtes, inventaire Avatar/Costume/PAT, deux barres de raccourcis, chat, mini-carte, lanceur, menu système, Options, fiche Character, Skills et Skill Tree, ainsi que les tutoriels d’Arua (suggestions, étapes et catalogue). Les familiers, le calendrier des événements, la roulette quotidienne, le Dungeon Finder et son classement, l’aperçu 3D du personnage, le clan, les amis, l’Item Mall, les boutiques des PNJ et les boutiques de joueurs visitées, l’aide et le panneau GM sont aussi disponibles dans les deux thèmes. La connexion, la sélection du serveur et les écrans de sélection, création native et renommage de personnage sont aussi portés. Ni Tauri, ni WebView, ni Node.js ne sont utilisés. Les panneaux conservent les commandes du client natif et ne changent ni le compte, ni le personnage, ni les règles du serveur.

`Character → Titles` est disponible en Modern, Classic et dans l’interface de secours egui. Les onglets `Challenge` et `Event` affichent les conditions, la progression et les bonus. Tu peux équiper un titre débloqué ou retirer le titre actif ; un titre enfant nécessite son parent débloqué. La progression et le titre équipé restent les mêmes sur le web et sur le desktop connecté au même serveur. Seuls les titres confirmés par le serveur sont affichés au-dessus des personnages et leurs bonus appliqués au HUD et à la fiche du joueur.

La fenêtre et l’affichage utilisent `achievements.json` du catalogue partagé. Pour un build installé, inclure le catalogue et les nouveaux documents RmlUi dans le pack initial ou dans une [mise à jour différentielle](#differential-asset-updates).

Depuis `rose-offline-client/`, avec Git, CMake, un compilateur C++17, `pkg-config` et FreeType installés (`brew install cmake pkgconf freetype` sur macOS ou `sudo apt install build-essential cmake pkg-config libfreetype6-dev libasound2-dev libudev-dev` sur Debian/Ubuntu) :

```sh
# Prépare une fois la version épinglée de RmlUi ; cette étape peut accéder à GitHub.
sh rose-rmlui/scripts/prepare-rmlui.sh

# Démarrage avec les mêmes arguments de données et de connexion que le client natif.
cargo run --locked --features rmlui -- --data-path ../rosebrowser/client/data
```

La compilation ne télécharge pas les sources RmlUi. Voir [`rose-rmlui/README.md`](rose-rmlui/README.md) pour utiliser un checkout local épinglé via `RMLUI_SOURCE_DIR`. Sans `--features rmlui`, le client utilise l’interface egui. Si RmlUi ne peut pas s’initialiser ou afficher la scène, le client journalise l’erreur et revient à cette interface pour la scène en cours. Les champs éditables gardent la saisie native (sélection, presse-papiers, IME et mot de passe masqué). Les confirmations modales en jeu suivent le thème dans RmlUi. Les infobulles, menus contextuels, confirmations hors jeu, avis non modaux et les autres fenêtres non portées utilisent encore egui. Avec les anciens XML, le créateur XML et sa prévisualisation restent disponibles. Les différences de rendu, notamment les ombres et le flou, sont documentées dans [`src/rmlui/documents`](src/rmlui/documents). `Échap` ferme d’abord le lanceur ou la mini-carte agrandie ; le menu système reste accessible via `Échap` ou le raccourci de sortie (`Alt+X` par défaut).

## Connexion WebSocket

En dehors d’un réseau de confiance, utiliser **WSS** via le même proxy TLS que RoseBrowser ; il n’est pas nécessaire d’exposer les ports TCP. Exemple dans le `config.toml` fourni avec `--config` (remplacer le domaine par celui du déploiement) :

```toml
[server]
ws_url = "wss://game.example.com/ws/{port}"
ws_origin = "https://game.example.com"
```

Le template est appliqué au login, au serveur de personnages et au serveur de jeu. `{port}` est le port **TCP** annoncé dans le protocole et utilisé dans les chemins du proxy. Pour un WebSocket direct de développement, `ws://{host}:{wsPort}` utilise le port TCP plus `ws_port_offset` (1 par défaut). `ws_origin` doit correspondre à un `Origin` accepté par le serveur. On peut aussi passer `--ws-url` et `--ws-origin` en ligne de commande. Le client ne retombe pas en TCP si le WebSocket échoue.

Les emblèmes personnalisés sont chargés depuis l’origine HTTPS du proxy `wss://…/ws/{port}`. Si le site du jeu est hébergé ailleurs ou si le client se connecte en TCP ou en WebSocket direct, indiquer son origine avec `clan_mark_origin` dans `[server]`. En local, `clan_mark_origin = "http://localhost:4040"` fonctionne si l’app web est lancée ; HTTP n’est accepté qu’en boucle locale. Sans origine, le nom du clan reste visible sans emblème personnalisé.

## Jouer le même personnage sur le web et sur le desktop

Les deux clients doivent viser **le même déploiement**. Le bouton **Play** du launcher vise `rose-portal.com` par défaut. L’exécutable natif lancé directement utilise un serveur local par défaut ; pour le connecter à la production, mettre ces valeurs dans le `[server]` de ton `config.toml` :

```toml
[server]
ws_url = "wss://rose-portal.com/ws/{port}"
ws_origin = "https://rose-portal.com"
```

Déconnecte-toi du premier client, puis utilise le **même compte permanent** et sélectionne le **même personnage** dans l’autre. Le serveur recharge sa progression, son inventaire et ses quêtes : il n’y a ni transfert ni copie à faire. `Character Select` n’est pas une déconnexion du compte. Si tu te reconnectes sans t’être déconnecté, le serveur révoque l’ancienne session après avoir vérifié tes identifiants ; il ne laisse pas les deux clients jouer en même temps. Les réglages d’interface et la progression des tutoriels d’Arua restent locaux à chaque client.

Le mode invité est réservé à RoseBrowser sur le web. Un joueur invité doit convertir son compte dans le jeu web avant de pouvoir reprendre le même personnage sur le desktop.

## Services web

Options à ajouter dans la section `[server]` de ton `config.toml` selon le déploiement :

```toml
[server]

# Lien vers le formulaire du jeu web, pas vers la page de réparation reset.html.
web_login_url = "https://rose-portal.com/"
# Page de paiement HTTPS associée au même serveur Rust.
mall_donation_url = "https://web.rose-portal.com/donate"
```

`Create or recover an account` ouvre le jeu web dans le navigateur système pour l’inscription ou la récupération par e-mail et Turnstile. Ensuite, se connecter ici avec le compte permanent.

Dans l’Item Mall, `Buy Points…` demande un jeton temporaire au serveur. `Open checkout in browser` ouvre le paiement, puis `Refresh` relit le solde en jeu. Le solde n’est jamais crédité par le client. En production, utiliser WSS, ne pas activer les traces détaillées des trames WebSocket, et exclure les paramètres de l’URL `/donate` des journaux HTTP. Les traces de paquets iROSE du fork masquent l’authentification et le jeton d’achat de points.

## État de la parité

Le HUD et les fenêtres ci-dessous fonctionnent avec le pack extrait de RoseBrowser, sans les anciens XML. Les actions de jeu passent par `rose-offline` : le natif ne tire pas les récompenses, ne fixe pas les prix et ne valide pas les transactions à la place du serveur.

| Domaine | Porté côté desktop |
| --- | --- |
| Entrée et HUD | Compte permanent, serveur/personnage, création de base et renommage obligatoire. Jauges joueur/cible/invocations, effets, mini-carte, chat, aide, annonces et menu système. |
| Contrôles | Ciblage à un ou deux clics, Ctrl/Cmd+clic de sélection, caméra clic droit/molette/flèches, WASD/ZQSD optionnel, raccourcis des fenêtres et ciblage de sort au sol. En zone PvP, le clic, l’attaque de base et les sorts offensifs peuvent viser un joueur adverse même s’il a la même équipe par défaut ; le serveur valide les attaques. |
| Inventaire et progression | Tri et déplacements synchronisés, costumes, barres `1`–`0`/`-`/`=` et `F1`–`F12`, fiche personnage et titres, compétences et arbre, journal et suivi de quêtes, dialogues PNJ avec les choix `1`–`9` / `0`. `Help → Fairy Tutorials` donne accès aux 46 leçons d’Arua avec progression par serveur/personnage ; les objectifs liés à des fenêtres non portées peuvent être passés manuellement. |
| Social et économie | Groupe, clan, amis, messages privés, chat Discord via le serveur de jeu, banque, devis des PNJ, échanges entre joueurs, et création de boutique personnelle avec ventes, ordres d’achat et vente hors ligne. |
| Fonctions RoseBrowser | Calendrier, roulette, classement de guerre de factions, achat/retrait en boutique et achat de points dans le navigateur. Essayage 3D cumulable depuis l’inventaire et la boutique (`Shift` + clic droit), sans équiper les objets. Familiers avec vêtements, accessoires et animations de soins et d’émotion, ateliers et parchemins, raffinage par compétence ou chez un PNJ, montures et véhicules, neige et donjons instanciés. Les 27 plans dédiés (`301–318`, `401–409`) ont un sol, des colliders, des télégraphes et une mini-carte générée ; les décors d’ambiance ne sont pas tous portés. |
| Administration | Panneau GM pour le rôle authentifié par le serveur : objets, monstres, cartes, joueurs, taux et commandes prises en charge. Les actions qui modifient le jeu passent par les commandes GM du serveur après confirmation. Aucune clé d’API admin dans le client. |

Les dialogues des PNJ et la fenêtre `Storage` reprennent la disposition de RoseBrowser en Modern, en Classic et dans l’interface de secours egui. Les réponses aux PNJ restent accessibles avec `1`–`9` et `0` ferme le dialogue. Au stockage, `Deposit` et `Withdraw` ouvrent le pavé de saisie des zulies. Glisse un objet du stockage vers l’inventaire pour retirer la pile entière, ou clique sur l’objet stocké pour choisir la quantité à retirer.

Chez un marchand PNJ, utilise `Ctrl` + clic sur un objet dans l’inventaire pour l’ajouter au panier de vente, ou `Alt` / `Option` + clic pour le vendre sans passer par le panier. Pour une pile, `M` choisit et confirme la quantité maximale ; `Échap` annule.

Dans la boutique d’un autre joueur, double-clique sur un objet de l’onglet `Sell` pour préparer un achat, ou dépose un objet de ton inventaire sur l’onglet `Buy` ouvert pour répondre à une demande. La quantité et le total restent à confirmer.

La compétence de base `Personal Store` ouvre la configuration de ta boutique. Comme dans RoseBrowser, fais glisser un objet de ton inventaire sur la grille `Sell` ou `Buy`, puis saisis son prix et sa quantité. Fais glisser une annonce hors de la grille pour la retirer. La configuration est disponible en RmlUi (Modern et Classic) et dans l’interface de secours egui. `Stop` ferme la boutique ; la croix masque seulement la fenêtre dans le client natif.

Comme dans RoseBrowser, les fenêtres d’artisanat sont indépendantes, sans onglets, en RmlUi (Modern et Classic) et dans l’interface de secours egui. Une compétence de fabrication ou la visite d’un atelier ouvre `Crafting` avec les catégories de recettes disponibles ; glisse les matériaux depuis l’inventaire. Utilise un `Blank Scroll` pour ouvrir `Write a Buff Scroll` sur cette pile. `Item Disassembly` ou le service de démontage d’un PNJ ouvre `Disassemble`, avec un aperçu de la gemme ou des matériaux récupérables. `Craft Vending` (`Item Craft`) ouvre `Craft Shop` pour configurer ton propre atelier. Le raffinage, via `Item Refining` ou l’option d’amélioration d’un PNJ, utilise toujours egui.

**Parité visuelle partielle :** le build RmlUi porte les panneaux de la section « Interface native RmlUi » ; cela ne couvre pas encore toute l’interface web. Il manque le multi-box intégré, les formulaires natifs d’inscription/récupération et certaines actions GM (notamment les commandes de bots). L’essayage n’inclut pas les traînées ni les émetteurs d’équipement, et dépend des modèles disponibles pour les montures et PAT. Les familiers jouent la pose du bain mais n’affichent pas sa cuve ni ses effets d’eau.

**Validation :** les tests ci-dessous couvrent notamment le protocole de connexion avec des réponses simulées, la progression des tutoriels et les commandes d’administration sans connexion au serveur de jeu. Le socle précédent a atteint Birth Island en TCP et WebSocket direct avec un serveur et une base jetables, et les zones 20 et 401 ont démarré sur macOS Apple Silicon. L’essai connecté n’a pas été relancé : le flux d’achat en ligne, les interactions complètes entre joueurs, le WSS public et la parité visuelle restent à valider.

Le build Tauri reste disponible jusqu’à validation de cette parité. Il n’y a pas encore d’installateur pour le natif. Pour compiler un binaire, utiliser `cargo build --locked --release` depuis ce dossier, avec les dossiers voisins du workspace. Le client et ses tests utilisent les catalogues du fork et les plans de RoseBrowser ; le workflow du dépôt client seul doit récupérer ces dossiers voisins.

## Prototype desktop : pack d’assets chiffré

Le mode `packed-assets` démarre depuis un ou plusieurs packs `.rpak`, sans `data.idx`, dossiers de développement ni extraction d’assets sur disque. Le pack couvre les données iROSE lues à la demande, les catalogues client, les icônes et les ressources natives (dont l’interface RmlUi, les shaders et la police du jeu). `rose-pack` prend ses entrées dans les dossiers habituels ; il ne copie pas le site web, les catalogues réservés au serveur ou les sauvegardes d’assets. Le développement sans `packed-assets` garde ses commandes actuelles.

Depuis `rose-offline-client/`, après la préparation RmlUi décrite plus haut (les commandes d’exécution ci-dessous sont pour macOS/Linux) :

```sh
cargo build --locked --release -p rose-asset-pack --bin rose-pack
cargo build --locked --release --features rmlui,packed-assets --bin rose-offline-client
mkdir -p target/packed-desktop
target/release/rose-pack keygen --output target/packed-desktop/prototype.key
target/release/rose-pack build --key target/packed-desktop/prototype.key --output target/packed-desktop/game.rpak
target/release/rose-pack verify --key target/packed-desktop/prototype.key --pack target/packed-desktop/game.rpak
cp target/release/rose-offline-client target/packed-desktop/
```

Depuis le dossier `target/packed-desktop/` (ou après avoir déplacé son contenu dans un dossier de test indépendant) :

```sh
./rose-offline-client --asset-pack game.rpak --asset-key-file prototype.key --check-assets
./rose-offline-client --asset-pack game.rpak --asset-key-file prototype.key
```

La première commande initialise les données et les index de modèles, teste l’interface RmlUi sans fenêtre ni serveur et affiche `Compiled UI: RmlUi`. La deuxième ouvre le jeu ; elle accepte la configuration réseau habituelle. Les sources et l’outillage de build ne sont pas requis au lancement, mais le binaire dépend toujours de bibliothèques d’exécution, dont FreeType avec RmlUi (voir `rose-rmlui/README.md`). Le jeu ne lit pas les autres sources d’assets configurées lorsque le pack est monté.

Le binaire Linux avec `packed-assets` doit être compilé pour l’architecture cible avec `rmlui,packed-assets`. Compiler sur Linux ou utiliser un [toolchain et un sysroot Linux explicites](rose-rmlui/README.md#setup-and-offline-build) depuis un autre système. Un binaire egui de développement ne remplace pas ce build. Pour corriger l’interface d’une installation existante, préparer une nouvelle révision signée du **jeu** : reconstruire le `.deb` ou le `.tar.gz` du lanceur ne change pas le binaire téléchargé.

`keygen` et `build` refusent d’écraser un fichier existant : garde la clé de test hors du dépôt Git et donne un nouveau nom au prochain pack. Une mauvaise clé ou un contenu altéré échoue à l’authentification ; les assets sont déchiffrés en mémoire au moment de leur lecture. La clé d’assets locale est récupérable et ne constitue pas un contrôle d’accès contre le joueur.

Tu peux aussi construire un pack initial en plusieurs parts : `maps`, `avatars`, `effects`, `sound`, `interface`, `catalogs` et `base` avec `rose-pack build --part <part>`. Monte-les ensemble en répétant `--asset-pack`, avec une seule clé. Ne mélange pas le pack `all` (par défaut) et ses parts : le client refuse les chemins en double entre packs complets. Pour mettre les assets à jour ensuite, utilise un patch plutôt que de reconstruire les packs complets : chaque reconstruction change leur empreinte, même si les sources sont identiques.

## Native launcher: signed updates

`rose-launcher` opens a native window without a terminal. It shows release notes and progress for the files that actually need downloading, then enables **Play** once the installation is verified. It verifies the manifest against the local Ed25519 public key, checks artifact sizes and SHA-256 hashes, and runs `--check-assets` before activating a new revision. If an update fails, the last verified installation remains playable if available. Old revisions are not removed automatically. Retrying restarts an interrupted file from the beginning but keeps files that were already verified. The launcher and `rose-release` are independent of Tauri and the game server.

### Local preview without publishing

From `rose-offline-client/`, after building the native client and creating `target/packed-desktop/game.rpak` as shown above:

```sh
cargo build --manifest-path launcher/Cargo.toml --locked --release --target-dir target --bins
mkdir -p target/desktop-updater
target/release/rose-release keygen \
  --private-key target/desktop-updater/test-signing.pk8 \
  --public-key target/desktop-updater/update-public.key
target/release/rose-release prepare \
  --private-key target/desktop-updater/test-signing.pk8 \
  --output-dir target/desktop-updater/feed \
  --channel test --version 0.1.0 --revision 1 \
  --executable target/release/rose-offline-client \
  --pack target/packed-desktop/game.rpak
```

Create `target/desktop-updater/launcher.toml` (paths are relative to this file):

```toml
channel = "test"
public_key_file = "update-public.key"
asset_key_file = "../packed-desktop/prototype.key"
install_dir = "install"
minimum_revision = 1
# Optional: use an existing game preferences file.
# client_config_file = "game-config.toml"
# For local development only: let that file select the game server.
# use_game_config_server = true
```

```sh
target/release/rose-launcher --config target/desktop-updater/launcher.toml \
  --source-dir target/desktop-updater/feed
```

Click **Play** once the installation is ready. `--update-only` verifies and installs updates without opening a window. `--offline` starts the last verified installation without contacting the update service; playing still requires a game server connection. By default, the launcher reads `launcher.toml` next to its executable or in the macOS app's `Contents/Resources` directory. Without `install_dir`, it uses the user's local data directory, with separate installations per channel and platform.

**Play** connects to production (`wss://rose-portal.com/ws/{port}`) by default, even with a `test` channel, a local update feed, or saved localhost game settings. To target another deployment, set `game_ws_url` and `game_ws_origin` together in `launcher.toml`. For local development, set `use_game_config_server = true` to use the native client's own server settings instead. These options do not change the update feed or rewrite your game preferences.

### Release notes

Pass `--notes path/to/notes.md` to `rose-release prepare` to include up to 8 KiB of UTF-8 text in the signed manifest. The launcher displays plain text, headings (`#`, `##`, or `###`), and bullet lists (`-` or `*`). Write these notes in English; the launcher displays them as supplied. No separate notes file needs to be hosted. Distribute the new launcher before publishing a manifest with notes: older launchers reject the new field. Omitting `--notes` keeps the published format compatible.

### Differential asset updates

For the alpha, publish the full pack at revision 1 with the native client built from this source. After the initial install, the launcher keeps the base pack and downloads only missing patches. A patch contains added or modified files and records for deleted files. Installed packs are neither downloaded again nor rewritten, and an unchanged game executable is reused as well. The client mounts the base and patches in the order specified by the signed manifest.

After the revision 1 local preview, edit your assets and prepare revision 2:

```sh
target/release/rose-pack build \
  --key target/packed-desktop/prototype.key \
  --patch-from target/packed-desktop/game.rpak \
  --output target/packed-desktop/patch-2.rpak

target/release/rose-release prepare \
  --private-key target/desktop-updater/test-signing.pk8 \
  --output-dir target/desktop-updater/feed \
  --channel test --version 0.1.1-alpha.1 --revision 2 \
  --executable target/release/rose-offline-client \
  --patch target/packed-desktop/patch-2.rpak
```

- For the next patch, repeat `--patch-from` for **every** pack in the previous release, in order: `game.rpak`, then `patch-2.rpak`, and so on. Keep the same key, the previous pack files, and the local feed. `--patch-from` compares the complete asset set (`--part all`), not a directory with only changed files. `--patch` rejects a patch built against a different base or in the wrong order.
- If no assets changed, `rose-pack` does not write a patch. To publish only a new executable, use `rose-release prepare --reuse-packs` instead of `--patch`.
- Players who skip releases download the missing patches in the chain. A new installation downloads the base and all active patches. Keep all referenced objects online. To compact a long chain (at most 128 packs total), publish a new full pack with `--pack`: **that revision** requires a new base download.

### HTTPS publishing

- Publish only `manifest.json` and `objects/` to a dedicated native feed, for example `https://downloads.example.com/rose-native/test/macos-aarch64/manifest.json`. Upload new objects before replacing the manifest; do not re-upload existing objects. Set `manifest_url` to the feed URL, omit `--source-dir`, and do not redirect these URLs.
- Repeat `--pack` for a release with multiple packs. Use the same asset key for every pack in an installation. Distribute the launcher, its config, the **public update verification key**, and the asset key through a trusted installer. The **private signing key** must stay outside the published directory and must not be distributed or committed.
- Use separate feeds for each channel and platform, and increase `--revision` on every release. To roll back content, republish it at a **higher revision**, passing its packs with `--pack` in their original order. The launcher refuses revisions lower than the installed revision or below `minimum_revision` (including on first launch).

The [native launcher installers](launcher/packaging/README.md) cover Windows x64, Linux x64, and macOS Intel and Apple Silicon. They do not include the game or its packs; the launcher downloads them on first run. Use the [portable RmlUi build](rose-rmlui/README.md#portable-macos-builds) for macOS releases so the downloaded game does not require Homebrew; Linux builds still need their system runtime libraries. The launcher does not update itself. The server, RoseBrowser, and its Tauri updater are unchanged.

## Tests ciblés

```sh
cargo test --locked -p rose-asset-pack
cargo test --manifest-path launcher/Cargo.toml --locked
cargo test --locked --lib
cargo test --locked --test native_protocol
# Exécution hors ligne, avec les assets extraits et les dépendances en cache :
cargo test --locked --offline --lib --test native_protocol -- --include-ignored
# Même suite avec RmlUi préparé, y compris les documents réels simulés à 1×/2× :
cargo test --locked --offline --features rmlui --lib --test native_protocol -- --include-ignored
# Vérifie que le catalogue d’Arua embarqué correspond aux sources web (Node requis uniquement ici) :
node src/rosebrowser_features/guide/export-catalog.cjs --check
```

Pour inspecter une carte sans compte ni serveur : `cargo run --locked -- --data-path ../rosebrowser/client/data --zone-viewer --zone 20`. Pour une carte de défi native, remplacer `20` par `401`.

Si le sol n’apparaît pas avec un pack, lancer le même binaire avec les mêmes arguments `--asset-pack` et `--asset-key-file`. Pour tester la transition depuis la carte de connexion, ajouter `--zone-viewer --zone 4`, puis charger `2 — City of Junon Polis` dans `Zone List` en laissant `Despawn` coché. `--zone-viewer --zone 2` sert de contrôle sans transition. Sous Linux, `RUST_LOG=info,wgpu_core=warn,wgpu_hal=warn,bevy_render::render_resource::pipeline_cache=debug` permet de relever l’adaptateur et les erreurs de chargement ou de shader sans se connecter. Le résultat de `--check-assets` seul ne valide pas le rendu du terrain.

Pour un essai d’auto-login, `--channel-id` attend l’index natif à partir de zéro (le canal `1` annoncé sur le réseau correspond à `--channel-id 0`). Avec un seul serveur et un seul canal, ne pas préciser les IDs. Ne pas passer de mot de passe réel en argument : utiliser le formulaire natif.
