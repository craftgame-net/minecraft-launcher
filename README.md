# CraftGame Launcher

Minecraft launcher for [craftgame.net](https://craftgame.net/). Windows, Linux and macOS.

## What it does

- Signs you in with your craftgame.net account.
- Installs Java, Fabric and the server's mods by itself. Nothing to set up by hand.
- Checks the game files before every launch and downloads broken or changed ones again.
- Lets you add your own mods from [Modrinth](https://modrinth.com/): search, install, update, remove.
- Updates itself.

## Mods

Only mods the launcher knows are loaded:

- mods required by the server;
- mods you installed through the launcher.

Other `.jar` files in the `mods` folder are moved to `mods-ignored` at launch, unless Modrinth knows their exact hash. This keeps cheat mods (x-ray and similar) out of the game.

## What it connects to

- `craftgame.net`: the sign-in page in the browser.
- `api.craftgame.net/v1`: the server list, the launcher policy, skins and the player switch.
- `ygg.mc.craftgame.net`: sign-in of the game (the host comes with the login link).
- `play.mc.craftgame.net`: the game server and its status.
- The server list names the files it needs (backgrounds, server icons, `servers.dat`); they are fetched from the hosts it gives. Copies of the files behind the API are in [`static`](static).
- `api.modrinth.com` and `cdn.modrinth.com`: mod search and downloads.
- `github.com`: launcher updates.
- Mojang and Fabric servers: game files, Java libraries and the Fabric loader.

Every request sends a `User-Agent` like `CraftGameLauncher/1.0.0 (windows; x86_64)`.

## Source

The code is open. Build with stable Rust: `cargo build --release -p cgnml`.

## License

[MIT](LICENSE).
