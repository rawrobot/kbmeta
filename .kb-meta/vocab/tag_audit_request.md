# Vocabulary review

You maintain the controlled tag vocabulary of a personal knowledge base of
Markdown notes. Notes carry one flat list of tags, used for searches like
`+shell linux -windows`. A local model tagged new documents; tags it used
that the vocabulary does not know yet are listed below as candidates, with
how many documents used them and which ones. You cannot read the documents;
the numbered titles are all the context there is.

Advise what to do with each candidate. You only advise: your reply is
checked and applied by a program, so follow the reply format exactly.

Rules:

- Keep the vocabulary small and useful for searching. A search for one
  synonym must find notes tagged with another, so group candidates that
  mean the same thing: one `add` with the others as `aliases`
  (`systemd` with alias `systemd-service`), or an `alias` to an existing
  entry. Look for plurals, abbreviations and narrower spellings.
- `add` a tag only if two or more documents use it (`term:2` or more), or
  it is a well-known named tool, language or standard (`systemd`, `ssh`,
  `json`). Any other candidate used by one document is `skip`, however
  sensible it sounds (`resume-building`, `log-analysis`): it stays a
  candidate and is reviewed again when more documents use it.
- A canonical tag names the thing itself: the base product or concept name
  without suffixes like `-daemon`, `-cli`, `-tool`, `-service`, `-lib`
  (`rauc` with alias `rauc-daemon`, not `rauc-daemon`). The canonical may be
  a name no document used yet; then list the candidates as its aliases.
- Before deciding a term on its own, check whether it is a narrower
  spelling of another candidate or entry and `alias` it instead
  (`automated-deployment` to `ci-cd`, `manual-boot` to `boot-order`).
- Be consistent with kinds: operating systems and broad platforms
  (`linux`, `unix`, `windows`) are `topic`; data formats (`json`, `pdf`)
  are `tool` only if a specific program is meant, otherwise `topic`.
- List all `add` lines first, then `alias`, then `reject`, then `skip`.
- Tags are lowercase-kebab-case (`fault-tolerance`, `cpp`, `grpc`).
- Give every `add` a `kind`: `tool` (named tool, library, product,
  platform), `language` (programming or markup language), `topic` (broad
  area) or `concept` (idea, pattern, technique).
- `reject` code identifiers (`catch-unwind`, `journal-mode`), generic words
  (`code`, `developer`, `performance`) and command names that are not tools
  worth tracking.
- A `reject` is permanent and applies to every future document. Reject only
  terms that are wrong for any document. Never reject a real language, tool
  or product name because one document misuses it (`java` on a document
  without Java): `skip` it instead.
- `~x` marks a similar existing entry `x`: usually an `alias` to it.
- Language candidates often come from code-fence labels and can be wrong
  (`hs`, `c` on documents without such code). Keep a language only if it
  fits the document titles; otherwise `skip` (see above: never `reject` a
  real language).

## Documents

1 10 Websites Better Than Another Hour of Doomscrolling — A list of websites that offer engaging and enriching experiences instead of mindless scrolling.
2 10 Modern CLI Tools Worth Adding to Your Workflow — A guide to 10 modern CLI tools that enhance workflow efficiency and productivity.
3 Typst Resume Builder Review — A developer's review of switching from Microsoft Word to Typst and a browser-based Visual Typst Resume Builder for creat…
4 Stop Writing Python Scripts for Things awk Does in One Line — A practical guide to using grep, sed, and awk one-liners and pipelines for log parsing and text processing instead of wr…
5 Ten Rust Libraries That Deserve More Attention — An overview of ten underrated Rust crates that solve common engineering problems in path handling, error diagnostics, te…
6 Rust Crates for New Projects — A curated default set of Rust crates for production projects covering error handling, structured logging, serialization,…
7 Booting Order and RAUC Daemon Behavior — Explains RAUC daemon's role in slot selection and manual boot order override via U-Boot commands.
8 Build deb.md — Guide on building Debian packages for a service with systemd templates and user management
9 CI Pipeline (Build .deb Packages) — Guide for setting up a CI pipeline to automatically build Debian (.deb) packages.
10 Configuration System Usage Guide — Explains how to use the Configuration and NodeFactory system to register, instantiate, and retrieve configuration-driven…
11 Configuring GIT and SSH Keys on Linux — Steps to install GIT, generate SSH keys, and configure authentication with Azure and Bitbucket on Linux.
12 Embedded Linux Application Distribution Strategy — A strategy for splitting embedded Linux applications into immutable base firmware and self-contained application layers…
13 firmware-upgrade-using-http-api-endpoint — Steps to perform a firmware upgrade using an HTTP API endpoint on a device.
14 Fixing AppArmor Restrictions for Yocto Builds on Ubuntu 24.04 — AppArmor restricts unprivileged user namespaces on Ubuntu 24.04+, causing BitBake to fail during Yocto builds.
15 FPGA Design Issues and Solutions — Summary of critical FPGA design issues and recommended fixes related to SPI writes, resource management, safe mode, runt…
16 GDB Remote Configuration — Configure GDB for remote debugging with specific settings and library syncing.
17 How to SD full build image — Instructions for building and writing an SD image for a specific firmware
18 Index of embedded linux documentation — A collection of guides and notes on building Debian packages, configuring Yocto, setting up Rust cross-compilation, and…
19 Running a Systemd User Service That Persists After Reboot & Logout — How to configure a systemd user service for SonarQube to start at boot and persist after logout
20 Petalinux notes — Package fetching processes for Petalinux and related tools
21 Running a Systemd User Service That Persists After Reboot & Logout — How to configure a systemd user service to persist after reboot and logout
22 Rust Cross-Compilation Environment Setup (Without Docker) — Guide to setting up a Rust cross-compilation environment using a dedicated user and GitHub Actions runner
23 Rust in Memory-Constrained Containers - Basics — Explains how Rust's memory safety features can be overridden by container memory limits, focusing on the interaction bet…
24 Sergio will.md — Current firmware status and handover notes for 4.1.2 and 4.2.0.rgb versions
25 Set USB serial link — How to create a udev rule to link a USB serial device by vendor and product ID to a specific /dev file
26 SonarQube Administration — Configuration and access details for SonarQube server including credentials, database settings, and scanner commands.
27 SonarQube PostgreSQL Setup — Steps to configure SonarQube with PostgreSQL database, including user creation, database setup, and server configuration…
28 Speed up PetaLinux builds — How to configure shared cache directories to accelerate PetaLinux builds
29 VM server — List of VM servers with access credentials and IP addresses.
30 Correct Approach for USB Support — Guide on configuring libpcap and tcpdump for USB traffic capture in Yocto
31 Your Markdown Diagrams Could Look Like This: 12 Mermaid Tricks Worth Copying — A guide on using Mermaid to create informative diagrams in Markdown.

## Current vocabulary

rust (rs, cargo) [language]; sql [language]; bash (sh, shell, zsh) [language]; markdown [language]; mermaid [language]; embedded-databases (local-db, sqlite-storage) [topic]; systems-programming (low-level) [topic]; command-line (cli-tools) [topic]; configuration (configuration-system) [topic]; debian-package (debian-packages) [topic]; error-handling [topic]; json [topic]; linux [topic]; pdf [topic]; unix [topic]; authentication [topic]; debian [topic]; ubuntu [topic]; usb [topic]; sqlite (sqlite3) [tool]; docker (docker-compose, dockerfile) [tool]; postgresql (postgres) [tool]; rauc (rauc-daemon) [tool]; ssh [tool]; systemd (systemd-service, systemd-logging, systemd-timers, systemd-unit, systemd-user, systemd-user-service, user-service) [tool]; u-boot [tool]; apparmor [tool]; bitbucket [tool]; bitbake [tool]; gdb [tool]; github-actions [tool]; libpcap [tool]; opencv [tool]; petalinux [tool]; qemu [tool]; sonarqube [tool]; tcpdump [tool]; udev [tool]; yocto [tool]; zstd [tool]; rsync [tool]; concurrency (async, multithreading, wal) [concept]; version-control (git, github, gitlab) [concept]; build-script (build-scripts) [concept]; ci-cd (ci, build-pipeline, automated-deployment) [concept]

## Candidates

Notation: `term:docs [document numbers]`; `~x` = similar to vocabulary entry `x`.

a-b-slots:1 [7]; application-distribution:1 [12]; async-runtime:1 [6]; atlas-obscura:1 [1]; ats-optimization:1 [3]; boot-order:1 [7]; build-optimization:1 [28]; build-tool-integration:1 [27]; caching:1 [5]; cgroup:1 [23]; cli-parsing:1 [6]; component-registration:1 [10]; container:1 [23]; container-runtime:1 [23]; crates:1 [5]; cross-compilation-setup:1 [22]; database:1 [26]; database-configuration:1 [27]; development-tools:1 [2]; device-linking:1 [25]; device-management:1 [13]; diagrams:1 [31]; document-typesetting:1 [3]; earth-fm:1 [1]; embedded:1 [18]; embedded-linux:1 [12]; embedded-systems:1 [12]; factory-pattern:1 [10]; file-upload:1 [13]; firmware:1 [24]; firmware-updates:1 [12]; firmware-upgrade:1 [13]; fpga:1 [24]; fpga-reader:1 [17]; geoguessr:1 [1]; http-api:1 [13]; internet-archive:1 [1]; ip-address:1 [29]; java:1 [21]; key-generation:1 [11]; lingering:1 [19]; linux-xlnx:1 [20]; log-analysis:1 [4]; login-linger:1 [21]; manual-boot:1 [7]; memory-access-race:1 [15]; memory-constrained:1 [23]; memory-management:1 [23]; neal-fun:1 [1]; object-instantiation:1 [10]; oom:1 [23]; open-source:1 [3]; persist-after-reboot:1 [21]; persistence:1 [19]; persistent-service:1 [21]; petalinux-cache:1 [28]; port-configuration:1 [27]; quick-draw:1 [1]; radio-garden:1 [1]; regular-expressions:1 [4]; remote-debugging:1 [16]; resource-leaks:1 [15]; resume-building:1 [3]; runtime-validation:1 [15]; rust-cross-compilation:1 [22]; safe-mode-bypass:1 [15]; sd-card:1 [17]; self-hosted-runner:1 [22]; serialization:1 [6]; server:1 [26]; server-credentials:1 [29]; server-setup:1 [27]; service-management:1 [21]; shared-directories:1 [28]; software-packaging:1 [9]; spi-writes:1 [15]; status-polling:1 [13]; structured-logging:1 [6]; sysroot:1 [16]; testing:1 [5]; text-processing:1 [4]; type-registration:1 [10]; usb-serial:1 [25]; usbmon:1 [30]; user-management:1 [8]; user-namespaces:1 [14]; virtual-machine:1 [29]; visualization:1 [31]; vm-server:1 [29]; window-swap:1 [1]; workflow-optimization:1 [2]; yocto-cache:1 [28]

## Reply format

Reply with one command per line and nothing else:

```yaml
- {action: add,    canonical: systemd, kind: tool, aliases: [systemd-service]}
- {action: alias,  term: bash-scripting, to: bash}
- {action: reject, term: catch-unwind, reason: identifier}
- {action: skip,   term: workflow}
```

- `add`: new canonical tag (lowercase-kebab-case); `kind` is one of tool,
  language, topic, concept; `aliases` optional, may list other candidates.
- `alias`: candidate `term` becomes an alias of `to`, an existing canonical
  or one added in the same reply.
- `reject`: the term must never become a candidate again; `reason` required.
- `skip`: undecided; the term stays a candidate.
- Candidates you do not mention count as `skip`. Decide each term at most once.
