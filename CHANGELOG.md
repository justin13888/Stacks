# Changelog

## [0.2.0-rc.3](https://github.com/justin13888/Stacks/compare/v0.2.0-rc.2...v0.2.0-rc.3) (2026-12-29)


### ⚠ BREAKING CHANGES

* keep resume positions from linked Beam servers ([#234](https://github.com/justin13888/Stacks/issues/234))

### Features

* connect Beam servers by address and key ([#230](https://github.com/justin13888/Stacks/issues/230)) ([87038b8](https://github.com/justin13888/Stacks/commit/87038b85f6cecdfb1edf07e666c2b1240fc79f5b))
* keep resume positions from linked Beam servers ([#234](https://github.com/justin13888/Stacks/issues/234)) ([5d42a6f](https://github.com/justin13888/Stacks/commit/5d42a6f599f2f6d569bde19de61a82f395fb4b6e))
* link Stacks and Beam accounts in the browser ([#231](https://github.com/justin13888/Stacks/issues/231)) ([28164d4](https://github.com/justin13888/Stacks/commit/28164d43d9289bb4b99a935e78972120e7c099cc))
* **link:** define the Stacks and Beam link protocol ([#228](https://github.com/justin13888/Stacks/issues/228)) ([cb61365](https://github.com/justin13888/Stacks/commit/cb613659370447254e6ec3885a0c33a6d6e59375))
* **link:** sync plays and unwatching with linked Beam servers ([#232](https://github.com/justin13888/Stacks/issues/232)) ([bfd9128](https://github.com/justin13888/Stacks/commit/bfd9128b675c424780b9ccd3c30217f1b82a68bd))
* match anime seasons between TMDB and AniList ([#233](https://github.com/justin13888/Stacks/issues/233)) ([e3a0236](https://github.com/justin13888/Stacks/commit/e3a0236bdcd119ceb4b0fa3b2febdaf9d67f705f))
* serve a linked user's planned titles to Beam ([#238](https://github.com/justin13888/Stacks/issues/238)) ([079aba1](https://github.com/justin13888/Stacks/commit/079aba145d3f95d0d1b1beac7d47ca55c2b2bba1))
* show cast, crew and companies on the title page ([#251](https://github.com/justin13888/Stacks/issues/251)) ([54570d8](https://github.com/justin13888/Stacks/commit/54570d86b33c72cca1ae0be5e4f89b154234211d))
* show what a linked user can play on Beam ([#236](https://github.com/justin13888/Stacks/issues/236)) ([3806124](https://github.com/justin13888/Stacks/commit/3806124e1bdfd6be78b3b65726f786081df883fa))
* **web:** put dates in plain sight on the library card ([#248](https://github.com/justin13888/Stacks/issues/248)) ([b631838](https://github.com/justin13888/Stacks/commit/b631838018bf3b90d9b37fab56216b982f836349))


### Bug Fixes

* **web:** count up only big stats, in whole numbers ([#243](https://github.com/justin13888/Stacks/issues/243)) ([d315eaa](https://github.com/justin13888/Stacks/commit/d315eaa8165e9d2cdb951fef24bd990bc8927201))
* **web:** keep the dialog a Select choice opens with Enter ([#252](https://github.com/justin13888/Stacks/issues/252)) ([6df2ed7](https://github.com/justin13888/Stacks/commit/6df2ed7065331cebfb26d93d09e917c2691db283))
* **web:** render inline formatting in AniList synopses ([#244](https://github.com/justin13888/Stacks/issues/244)) ([d52028b](https://github.com/justin13888/Stacks/commit/d52028b19348862de34b07f47e89ac087bd37f3c))
* **web:** return focus to what opened a dialog ([#249](https://github.com/justin13888/Stacks/issues/249)) ([775287f](https://github.com/justin13888/Stacks/commit/775287f127f3fbc16c93e13cf090f411026ccd22))


### Documentation

* describe how Stacks uses the link crate ([5d19005](https://github.com/justin13888/Stacks/commit/5d19005c9df2f48a26dad1863e9ffeabb0fba236))


### Continuous Integration

* stop PR edits and mutation tests from delaying merges ([db8368f](https://github.com/justin13888/Stacks/commit/db8368f3c0a72628d89ffe62d28447cb76eca90c))
* upgrade vibe-check to 0.3.0 and drop the cargo audit job ([#246](https://github.com/justin13888/Stacks/issues/246)) ([e16822f](https://github.com/justin13888/Stacks/commit/e16822f5a4eedc257c3284960b69fe847113c818))

## [0.2.0-rc.2](https://github.com/justin13888/Stacks/compare/v0.2.0-rc.1...v0.2.0-rc.2) (2026-12-28)


### Documentation

* name the current prometheus exporter version ([922ef81](https://github.com/justin13888/Stacks/commit/922ef81a0125b8bae246827831b9a13e862ca238))


### Continuous Integration

* sign the release pull request's lockfile commit ([e329270](https://github.com/justin13888/Stacks/commit/e3292708f8a5ec4cc39e7e9f681f44cf19cd0adf))

## [0.2.0-rc.1](https://github.com/justin13888/Stacks/compare/v0.1.0...v0.2.0-rc.1) (2026-12-28)


### ⚠ BREAKING CHANGES

* remove API tokens ([#208](https://github.com/justin13888/Stacks/issues/208))
* adopt an import as a plan instead of applying it ([#201](https://github.com/justin13888/Stacks/issues/201))
* notify only through admin-configured channels ([#198](https://github.com/justin13888/Stacks/issues/198))
* account for every part of an imported file ([#196](https://github.com/justin13888/Stacks/issues/196))
* sign in to FAPI 2.0 providers with a client key ([#194](https://github.com/justin13888/Stacks/issues/194))
* **deps:** bump all outdated dependencies ([#147](https://github.com/justin13888/Stacks/issues/147))

### Features

* account for every part of an imported file ([#196](https://github.com/justin13888/Stacks/issues/196)) ([a7e9c27](https://github.com/justin13888/Stacks/commit/a7e9c270b9d6a4023b3d71f017dc3785cf7b26e9))
* adopt an import as a plan instead of applying it ([#201](https://github.com/justin13888/Stacks/issues/201)) ([d7bbfb1](https://github.com/justin13888/Stacks/commit/d7bbfb1ecbe924548728d497bd8a13d0977cc2e4))
* **core:** adopt cameo 0.5 and drop its upstream-gap workarounds ([#151](https://github.com/justin13888/Stacks/issues/151)) ([53951b9](https://github.com/justin13888/Stacks/commit/53951b9cd4479f3edfc970c8edf65d80b310e409))
* **core:** share one adaptive limiter per metadata provider ([#192](https://github.com/justin13888/Stacks/issues/192)) ([7f6aaf4](https://github.com/justin13888/Stacks/commit/7f6aaf438bae9ad671372db89b3fc8800c99ebb8))
* import a pasted MyDramaList list ([#207](https://github.com/justin13888/Stacks/issues/207)) ([21c516c](https://github.com/justin13888/Stacks/commit/21c516cf8e1edba0f2b61b69fa07b49bdfd1fd1b))
* notify only through admin-configured channels ([#198](https://github.com/justin13888/Stacks/issues/198)) ([a743d3f](https://github.com/justin13888/Stacks/commit/a743d3f8acc160f25394e0e217864e6dc954b113))
* remove API tokens ([#208](https://github.com/justin13888/Stacks/issues/208)) ([baffc78](https://github.com/justin13888/Stacks/commit/baffc784e495f2b0afc2e25ba827c89f37a91b95))
* sign in to FAPI 2.0 providers with a client key ([#194](https://github.com/justin13888/Stacks/issues/194)) ([e90d772](https://github.com/justin13888/Stacks/commit/e90d772e3db9be17f1129cfa3c88875ead007f04))


### Bug Fixes

* **ci:** read e2e:down's profiles from mise.toml, not its display ([#195](https://github.com/justin13888/Stacks/issues/195)) ([56cd950](https://github.com/justin13888/Stacks/commit/56cd950c963110977d300477cbc753f38866e968))
* **ci:** run codegen once in the pre-push hook ([#206](https://github.com/justin13888/Stacks/issues/206)) ([762f6cd](https://github.com/justin13888/Stacks/commit/762f6cdeb8cac8ddbd57fc377ea7e62605d3e27e))
* **core:** report imported tag names over 100 characters ([#203](https://github.com/justin13888/Stacks/issues/203)) ([78d89ab](https://github.com/justin13888/Stacks/commit/78d89abdcd483604dcffe195a4903d4758c02cad))
* drop stale variables from .env.example ([#132](https://github.com/justin13888/Stacks/issues/132)) ([d0f45fa](https://github.com/justin13888/Stacks/commit/d0f45fa4dc59878a811ea0dde7862a56f121aeb0))
* **web:** hide chart captions and fill empty stats cards ([#191](https://github.com/justin13888/Stacks/issues/191)) ([139f5de](https://github.com/justin13888/Stacks/commit/139f5de04bfa73a93cdd73c928e1366c95ac8277))


### Documentation

* explain a channel kept down by a refused send ([#204](https://github.com/justin13888/Stacks/issues/204)) ([28bdaf0](https://github.com/justin13888/Stacks/commit/28bdaf051580117242f3d211a32e2bd5002c52ed))


### Build System

* **deps:** bump all outdated dependencies ([#147](https://github.com/justin13888/Stacks/issues/147)) ([afec640](https://github.com/justin13888/Stacks/commit/afec6409909bfda4c5923615d1471a3250048a7f))
* **deps:** fix the advisories failing the audit ([#185](https://github.com/justin13888/Stacks/issues/185)) ([fd941f4](https://github.com/justin13888/Stacks/commit/fd941f4200a761d141e8ad0182128801ed5c169b))
* **deps:** ignore the unmaintained chrono advisory ([#149](https://github.com/justin13888/Stacks/issues/149)) ([d256a01](https://github.com/justin13888/Stacks/commit/d256a01fdfa15df31e1483fac21990ea6fccbbce))
* float the Rust toolchain on latest stable ([#158](https://github.com/justin13888/Stacks/issues/158)) ([3a5ee76](https://github.com/justin13888/Stacks/commit/3a5ee762d374ac6899a5e323626a020139e742d0))
* keep line tables only in dev builds ([#131](https://github.com/justin13888/Stacks/issues/131)) ([3e361c4](https://github.com/justin13888/Stacks/commit/3e361c4f9a0eb77906f0614e9b0b3b9fabed74f7))
* replace the justfile with mise tasks ([#133](https://github.com/justin13888/Stacks/issues/133)) ([2b17e01](https://github.com/justin13888/Stacks/commit/2b17e01ec1aa6aec7e08ab1e25f9970341566904))


### Continuous Integration

* cut release candidates from release-please ([#211](https://github.com/justin13888/Stacks/issues/211)) ([715050e](https://github.com/justin13888/Stacks/commit/715050e9849a171c2d64e4f0bee7b194460122d1))
* drop the 0.1.0 release-as pin ([#129](https://github.com/justin13888/Stacks/issues/129)) ([639122a](https://github.com/justin13888/Stacks/commit/639122a2b6519658814ca604c8ecf92116f96072))
* move the checks vibe-check covers under ci-ok ([#193](https://github.com/justin13888/Stacks/issues/193)) ([8b63f27](https://github.com/justin13888/Stacks/commit/8b63f271938be5bdf218b00693bf1c9e4887f1f1))
* move the remaining checks into the vibe-check job ([#213](https://github.com/justin13888/Stacks/issues/213)) ([c7eb1fb](https://github.com/justin13888/Stacks/commit/c7eb1fbba8220d4dc92aa3e3f8ef8933570710af))
* open release pull requests as a GitHub App ([#209](https://github.com/justin13888/Stacks/issues/209)) ([15079ae](https://github.com/justin13888/Stacks/commit/15079ae68c1e582965bbc5beb69e0c8c468bc4e8))
* trial vibe-check side by side ([#167](https://github.com/justin13888/Stacks/issues/167)) ([aac3f08](https://github.com/justin13888/Stacks/commit/aac3f08cd6883b5ce6b52947d3cab2583131ee28))

## 0.1.0 (2026-10-29)


### Features

* add entry tags and year-in-review stats ([#41](https://github.com/justin13888/Stacks/issues/41)) ([50ef0c7](https://github.com/justin13888/Stacks/commit/50ef0c76a3a8816d3de9c83934b4e606c258aa4f))
* **api:** replace Salvo with kynos and redesign the REST API ([25ac3cc](https://github.com/justin13888/Stacks/commit/25ac3cca8dd37d02d7637d6815e1d42c5da05978))
* **core:** airing-anime and regional drama discovery feeds ([#25](https://github.com/justin13888/Stacks/issues/25)) ([029f55a](https://github.com/justin13888/Stacks/commit/029f55a98e5ebd6a9e4cc7fe9df65abdfa54cf1f))
* **core:** announce new episodes of anilist shows ([#128](https://github.com/justin13888/Stacks/issues/128)) ([bacf916](https://github.com/justin13888/Stacks/commit/bacf916d9e165138b1d1248073362318a6ab5bca))
* **core:** complete an ended show on its last episode ([#113](https://github.com/justin13888/Stacks/issues/113)) ([b8d3858](https://github.com/justin13888/Stacks/commit/b8d3858bfa9af5c3ca3fee7566376b4b7ab4888a))
* **core:** lossless backup round trip and resolvable imports ([8ebeee3](https://github.com/justin13888/Stacks/commit/8ebeee315c573883a4ceecd8302b7736f831a23b))
* **core:** make every metadata call resilient to upstream failures ([f362487](https://github.com/justin13888/Stacks/commit/f362487038437a4237362f95cc7ee73ac32309ff))
* **core:** rebuild the data model on a lossless baseline schema ([7329506](https://github.com/justin13888/Stacks/commit/7329506671035368f85c869ec01e629b9d28a6a0))
* expose title formats, romaji and play ids, and restore plays ([#37](https://github.com/justin13888/Stacks/issues/37)) ([d8fca74](https://github.com/justin13888/Stacks/commit/d8fca74f5d91d741f1e81fbd77df094e26d26af4))
* filter smart lists by category, tag and own score ([#127](https://github.com/justin13888/Stacks/issues/127)) ([98afab1](https://github.com/justin13888/Stacks/commit/98afab18f2933085fb76717b138b86f927f0d5fb))
* let an admin permanently delete a user's account ([#119](https://github.com/justin13888/Stacks/issues/119)) ([6a50359](https://github.com/justin13888/Stacks/commit/6a50359598208625975130275c4570e2e413674e))
* remove titles and date past viewings ([#106](https://github.com/justin13888/Stacks/issues/106)) ([0512823](https://github.com/justin13888/Stacks/commit/0512823eb3a88fe199d680d518c2faf66d42ed70))
* test channels, skip and re-point import rows, filter jobs ([#43](https://github.com/justin13888/Stacks/issues/43)) ([8c4f9d5](https://github.com/justin13888/Stacks/commit/8c4f9d57dfb67636037b31926e1377a119fabc46)), closes [#39](https://github.com/justin13888/Stacks/issues/39)
* **web:** add a smart-list filter editor to the list form ([#97](https://github.com/justin13888/Stacks/issues/97)) ([b54eb67](https://github.com/justin13888/Stacks/commit/b54eb675672d740347cfdb1898d42513f8202bac))
* **web:** design system, app shell, cookie auth, command palette ([15b6bae](https://github.com/justin13888/Stacks/commit/15b6bae5a58565afb722c92a46dfcfb2e5c46106))
* **web:** discover, lists, tags, history with undo and stats ([#36](https://github.com/justin13888/Stacks/issues/36)) ([80905fa](https://github.com/justin13888/Stacks/commit/80905fa67fdd932319c2c8328fcb1a8d51ee9250))
* **web:** settings, import wizard, backup, trash and admin ([#40](https://github.com/justin13888/Stacks/issues/40)) ([98eb725](https://github.com/justin13888/Stacks/commit/98eb725facc52cc2fce9cf0591d068552f8242c1))
* **web:** title detail, library views, up next and calendar ([2a3adb0](https://github.com/justin13888/Stacks/commit/2a3adb0a5ed47ff784df3e6eb729fbed418d829d))


### Bug Fixes

* **api:** honour the configured log level ([#73](https://github.com/justin13888/Stacks/issues/73)) ([a20978c](https://github.com/justin13888/Stacks/commit/a20978c97a22a56b6352b6d9dc58adb589fc036c)), closes [#56](https://github.com/justin13888/Stacks/issues/56)
* **core:** accept only canonical numeric parts in title refs ([#63](https://github.com/justin13888/Stacks/issues/63)) ([07be596](https://github.com/justin13888/Stacks/commit/07be596a5db3eae3e2d2c0d587ea4b8bfe70449b)), closes [#55](https://github.com/justin13888/Stacks/issues/55)
* **core:** acquire the AniList rate slot outside the call deadline ([#31](https://github.com/justin13888/Stacks/issues/31)) ([38dec1c](https://github.com/justin13888/Stacks/commit/38dec1cbe963aa5f911bbcdb1ffbd128367fe654))
* **core:** bound notification deliveries with HTTP timeouts ([05d0792](https://github.com/justin13888/Stacks/commit/05d079275f51fe040b35a2eaafb4b799ecbb2cf0))
* **core:** keep every entry event when restoring a backup ([#99](https://github.com/justin13888/Stacks/issues/99)) ([a66b9e2](https://github.com/justin13888/Stacks/commit/a66b9e27dda1d3e8a5bd8601792fe66a02966999))
* **core:** keep list position keys short as lists grow ([18c1c36](https://github.com/justin13888/Stacks/commit/18c1c3623857ca8825dd926477e5920809d0c81c))
* **core:** prune finished jobs past a configurable retention ([#78](https://github.com/justin13888/Stacks/issues/78)) ([0e94b62](https://github.com/justin13888/Stacks/commit/0e94b624a632596c2cf8ef07924accad36ce879d))
* **core:** refuse a rewatch play before the last run finished ([#120](https://github.com/justin13888/Stacks/issues/120)) ([6f2f34f](https://github.com/justin13888/Stacks/commit/6f2f34f4a1e5401da36482898f3f8baab718c422))
* **core:** refuse GCP's IPv6 metadata address ([#118](https://github.com/justin13888/Stacks/issues/118)) ([1d255a2](https://github.com/justin13888/Stacks/commit/1d255a2fcd5b0ec21b53aaff0c102a98bef39e3b))
* harden compose for SELinux hosts and pass every WW_ variable ([#96](https://github.com/justin13888/Stacks/issues/96)) ([87c85f7](https://github.com/justin13888/Stacks/commit/87c85f7b47e2d777374d6ac3224ac921302619c3))
* harden web headers, split-origin CSRF and CSV export ([#105](https://github.com/justin13888/Stacks/issues/105)) ([255f04d](https://github.com/justin13888/Stacks/commit/255f04d975b7033f76c01cf69a54e7f8078e6f43))
* install the metrics recorder first and fix the breaker test ([#100](https://github.com/justin13888/Stacks/issues/100)) ([7ffae93](https://github.com/justin13888/Stacks/commit/7ffae93512b2dffa5a14fd8c5c65c85fa08571f0))
* keep credentials out of logs and classify a bad TMDB key ([#111](https://github.com/justin13888/Stacks/issues/111)) ([efbce2c](https://github.com/justin13888/Stacks/commit/efbce2c4f604268301ae2224b4c49e614a7b59cd))
* log episodes for AniList shows ([#107](https://github.com/justin13888/Stacks/issues/107)) ([033f8ac](https://github.com/justin13888/Stacks/commit/033f8ac7ee0b9e449fba3f9e29d5d534da68bf60))
* never overwrite a library entry when adding a title ([#101](https://github.com/justin13888/Stacks/issues/101)) ([ecafabc](https://github.com/justin13888/Stacks/commit/ecafabc444b9988830e2f8e3ead5ac2c9fee69a8))
* refuse a play dated before the previous run's completion ([#114](https://github.com/justin13888/Stacks/issues/114)) ([a8d803e](https://github.com/justin13888/Stacks/commit/a8d803e7a312c9426915ce69cbcd45206975e78d))
* refuse internal addresses for notification deliveries ([#116](https://github.com/justin13888/Stacks/issues/116)) ([71d5bc7](https://github.com/justin13888/Stacks/commit/71d5bc7139f5c15ea22e1196e57bed4d8bae16cc))
* release in-flight jobs when the api shuts down ([#69](https://github.com/justin13888/Stacks/issues/69)) ([8c2dde6](https://github.com/justin13888/Stacks/commit/8c2dde6d1a5e2a6f113588e1e41c27454caed083)), closes [#47](https://github.com/justin13888/Stacks/issues/47)
* **web:** let only the latest notes save change the save status ([#35](https://github.com/justin13888/Stacks/issues/35)) ([e066695](https://github.com/justin13888/Stacks/commit/e066695bc188f1d9a58c7360b4a31d8bc21cceeb))
* **web:** send notes saves in order so an older note never wins ([#72](https://github.com/justin13888/Stacks/issues/72)) ([6dd22d2](https://github.com/justin13888/Stacks/commit/6dd22d2e68faee8fc6a115d8e035b5b894c9bde3))


### Performance Improvements

* **core:** batch the episode upserts of a season read ([#125](https://github.com/justin13888/Stacks/issues/125)) ([b9e04d4](https://github.com/justin13888/Stacks/commit/b9e04d421d13fb605aac96dcb3b1e4c9a73b59c8))


### Code Refactoring

* **api:** drop the unused /data volume and stacks_data mount ([46a6dd3](https://github.com/justin13888/Stacks/commit/46a6dd352cc866f7c0fd0e431689c6d04099ae6a))
* **core:** remove dead code and tidy module boundaries ([#77](https://github.com/justin13888/Stacks/issues/77)) ([3ba91a7](https://github.com/justin13888/Stacks/commit/3ba91a701d3a3ca2358707707d2543bf0cbe89c6))
* **core:** remove unused WW_DATA_DIR and WW_CAMEO_CACHE_DIR ([#62](https://github.com/justin13888/Stacks/issues/62)) ([29feeb9](https://github.com/justin13888/Stacks/commit/29feeb99b0e0644478c93fa4e7d6b599da3d4f1f))
* remove the never-raised upcoming_release event ([#79](https://github.com/justin13888/Stacks/issues/79)) ([ae72845](https://github.com/justin13888/Stacks/commit/ae72845b8c496b13f1219393812f66c5fcf35ab9))
* **web:** move shared helpers to ui and lib, fix test timing ([#59](https://github.com/justin13888/Stacks/issues/59)) ([033981b](https://github.com/justin13888/Stacks/commit/033981be0081b1f086a09cd0d9965495b1b554dc))


### Documentation

* align contributor docs and ADRs with the kynos codebase ([#76](https://github.com/justin13888/Stacks/issues/76)) ([406abb1](https://github.com/justin13888/Stacks/commit/406abb128ddbcdd087c729fed17d80477c3f7e61))
* bring the docs in line with the shipped product ([#108](https://github.com/justin13888/Stacks/issues/108)) ([2f99013](https://github.com/justin13888/Stacks/commit/2f9901328b9b1a840cb009814e33feacd92d2982))
* drop stale WW_SECRET_KEY and gen-secret setup instructions ([#24](https://github.com/justin13888/Stacks/issues/24)) ([9ed4c52](https://github.com/justin13888/Stacks/commit/9ed4c522928d8b24171b5aad32915e3fca96ac6a))
* state ADR rules in the present tense ([#70](https://github.com/justin13888/Stacks/issues/70)) ([64f074f](https://github.com/justin13888/Stacks/commit/64f074f3974fb2f9714c107b72aa6bd60c2382c0))


### Build System

* **deps:** update vulnerable deps, pin images, add dependabot ([#98](https://github.com/justin13888/Stacks/issues/98)) ([f4e0747](https://github.com/justin13888/Stacks/commit/f4e0747dc735b98733bfab7dec4cbb43846fe2cd))


### Continuous Integration

* **deps:** bump the actions group with 6 updates ([#104](https://github.com/justin13888/Stacks/issues/104)) ([ba71cee](https://github.com/justin13888/Stacks/commit/ba71cee7cf002f585c6bafa018294e1e996ecfc8))
* enforce conventional commits and automate signed, attested releases ([#15](https://github.com/justin13888/Stacks/issues/15)) ([5c2ab9e](https://github.com/justin13888/Stacks/commit/5c2ab9e4bbca0ebeff2b5fd78bd19fe94be843d0))
* gate coverage at 80%, file length and mutants; fix CI gaps ([#60](https://github.com/justin13888/Stacks/issues/60)) ([02a658c](https://github.com/justin13888/Stacks/commit/02a658c142f9e7e89cd3aff68dce7d8e5d8b1588))
* lint every master push and document title-only squashes ([#95](https://github.com/justin13888/Stacks/issues/95)) ([aa863a3](https://github.com/justin13888/Stacks/commit/aa863a3c9290f47cc89e7d91a4a5a93baa994e88))
