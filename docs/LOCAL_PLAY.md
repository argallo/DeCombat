# Play on your own PC, with bots

If your ping to the public servers is high, run everything on your own PC: the server, the bots and the game. Your ping
is then that of your own machine (0 to 2 ms). You need no account on a public server and no internet connection, and
nothing listens outside your PC.

What is different from a public server:

- **Your progress is local.** Rank, GP, NX and inventory live in a database on your PC, apart from every other server.
- **You play with bots**, and with whoever you let in ([Friends](#friends)).
- **The server programs are yours to keep up to date.** The game's own update does not replace them.

The Windows steps were checked on 2026-12-19 with the downloads of v0.8.0-beta9, with a scripted player in place of a
person at the keyboard. The macOS and Linux section uses the same programs and was not run again for this page.

## The four programs

| program | what it does | Windows download that holds it |
|---|---|---|
| `DeCombat.exe` | the game | `DeCombat-win-<tag>.zip` |
| `dc-botclient.exe` | the bots | `DeCombat-win-<tag>-bots.zip` |
| `dc-lobby-server.exe` | the server: accounts, lobby and rooms. It starts one `dc-dserver` per match | `DeCombat-MapKit-win-<tag>.zip` |
| `dc-dserver.exe` | runs one match | `DeCombat-MapKit-win-<tag>.zip` |

There is no server download of its own for Windows yet. The two server programs are in the MapKit zip, which carries
them for its Play button. Take all four from the **same release**: a game and a server of different releases may not
understand each other.

## Windows

1. From the [latest release](https://github.com/argallo/DeCombat/releases/latest) download the three zips of the table.
   Save [play_local.bat](https://raw.githubusercontent.com/argallo/DeCombat/master/tools/play_local.bat) as well
   (right-click, "Save link as"; the name must end in `.bat`, not `.bat.txt`).
2. Unzip the game zip and the bots zip into the same place. From the MapKit zip copy only `dc-lobby-server.exe` and
   `dc-dserver.exe`. Put `play_local.bat` and your Combat Arms folder (the one with `Engine.exe` and `Game`) next to
   them:

   ```text
   DeCombat-win-<tag>\
     DeCombat.exe
     dc-botclient.exe
     dc-lobby-server.exe       from the MapKit zip
     dc-dserver.exe            from the MapKit zip
     play_local.bat
     Combat Arms\              your own 2009 client folder
   ```

3. Double-click `play_local.bat`. It starts the server and five bots, each in a minimised window, then the game.
   Windows may ask about each new program once (SmartScreen: "More info", then "Run anyway").
4. On the login screen type any name (3 to 16 letters or digits) and any password: the first login makes the account,
   and your own server does not check the password. Choose a nickname, pick the server and a channel, create a room
   and press Start. The bots walk into the room as soon as it exists and get ready by themselves.
5. Close the game when you are done. The launcher then stops the bots and the server.

`play_local.bat 7` starts seven bots and `play_local.bat 0` none. Anything after the number goes to the game:
`play_local.bat 3 --windowed`.

Two things keep bots out of a room: a room password, and a weapon limit their guns fail (a "Sniper Only" room).

## The bots

- The launcher's bots are called `PoolBot<n>`. It starts at most seven.
- **Skill and style.** Open `play_local.bat` in Notepad and change the line `set "BOT_OPTIONS=--skill 30-65"`. A level
  is 0 to 100, or a range from which each bot draws its own: up to 30 is a beginner, 30 to 65 an average player (the
  default), 65 and up a good one. `--skill 20` is easy, `--skill 80` is hard. Add `--style human` for the newer bots
  that move and aim more like a person. [BOTS.md](BOTS.md) describes both styles.
- **They earn nothing; you are paid as usual**, however many there are.
- **More than seven, or bots with names and guns you choose.** While the server runs, open
  <http://127.0.0.1:10090/ops/classic#bots> in your browser. Under "Add a group" give a name prefix, how many (1 to
  15), the skill, the play style and, if you like, their guns, then press "Add group". The server keeps the group and
  starts its bots by itself at every start, so from then on run `play_local.bat 0`. All groups together hold at most 21
  bots. The page answers only on this PC. Details: [BOTS.md](BOTS.md#bots-the-lobby-runs).

## Your character on your own server

A new character starts with 10,000 GP. For more, set what new characters get in `play_local.bat`:

```bat
set "SERVER_OPTIONS=--start-gp 500000 --start-nx 100000"
```

A character that exists already gets it from the account command, with the login name you typed on the login screen
(it counts from your next login):

```bat
dc-lobby-server.exe account --db data\ca.db grant YourLogin --gp 500000 --nx 100000
```

Everything the server keeps is in the `data` folder next to the programs: `ca.db` (accounts and progress), `lobby.log`,
`game.log` and the bots' logs in `data\bots\logs`. Copy `ca.db` to back your progress up. To start over, stop the
server and delete the folder.

## By hand

The launcher runs three commands. Run them yourself, each in its own console window opened in the folder of the
programs, when you want the server to stay up between games or want other settings.

The server (Ctrl+C stops it):

```bat
set CA_ROM=C:\Games\DeCombat\Combat Arms
set DC_DSERVER__TICK_HZ=30
set DC_BOTS__MANAGED=true
dc-lobby-server.exe --dserver --admin 127.0.0.1:10090
```

`CA_ROM` is your Combat Arms folder. `--dserver` lets the server start a game server for each room. `--admin` gives the
status page and the stop command. `DC_DSERVER__TICK_HZ=30` runs matches at 30 ticks a second, as the project's public
servers do; the built-in 10 feels slower. `DC_BOTS__MANAGED=true` lets the server run the bot groups of its Bots page
(without groups it starts none). `dc-lobby-server.exe doctor` checks the set-up without starting anything and prints
one OK, WARN or FAIL row per check.

The bots (Ctrl+C, or the `stop` line, ends them):

```bat
dc-botclient.exe swarm --server 127.0.0.1 --rom "C:\Games\DeCombat\Combat Arms" --count 5 --dir data\bots
dc-botclient.exe swarm stop --dir data\bots
```

`--dir` keeps these bots' state and logs apart from the bots you run on a public server with `bots.bat`. Without
`--rom` the bots have no map to walk on and stand still.

The game:

```bat
DeCombat.exe --menu lobby --lobby 127.0.0.1:10000 --rom "C:\Games\DeCombat\Combat Arms"
```

A double-click on `DeCombat.exe` still opens the public server its download was made for.

More settings (a `server.toml`, ports, logs, running it as a service): [SERVER.md](SERVER.md).

## macOS and Linux

**Linux.** The servers and the bot program are in `decombat-servers-linux-x86_64-<tag>.tar.gz` (`bin/dc-lobby-server`,
`bin/dc-dserver`, `bin/dc-botclient`), the game in `DeCombat-linux-x86_64-<tag>.tar.gz` (`bin/dc-client`). The three
commands of "By hand" are the same without `.exe`, with `export CA_ROM=...` in place of `set`.

**macOS.** The server programs are inside the MapKit app (`DeCombat MapKit.app/Contents/MacOS/dc-lobby-server` and
`dc-dserver`), the bot program is `dc-botclient` in the game zip, and the game is
`DeCombat.app/Contents/MacOS/dc-client`. Run the three commands of "By hand" with those paths.

**From source, on either.** Build the four programs and let the script do the rest (it is what `play_local.bat` is
on Windows):

```sh
cargo build --release -p dc-client -p dc-lobby-server -p dc-dserver -p dc-botclient
DC_LOCAL_PILOT=0 tools/play_local_mac.sh "/path/to/Combat Arms" YourName 5
```

On Windows a source build works with the launcher too: copy `tools\play_local.bat` into `target\release` and set
`CA_ROM`. It starts `dc-client.exe` when there is no `DeCombat.exe`.

## Friends

The server of this page listens on 127.0.0.1 only: nobody else can reach it. To let friends on your network or over
the internet in, it has to listen on your network address, check passwords and have its ports open. That is
[HOSTING.md](../HOSTING.md). Their ping is then the distance to your PC.

## If something goes wrong

| what you see | what to do |
|---|---|
| "The server did not start" | The launcher prints the server's own check below that line. A WARN on `port auth` means port 10000 is taken, usually by a DeCombat server that is still running: close its window. A FAIL on `rom` ("matches no known build") means the folder is not the 2009 EU client. |
| "dc-lobby-server.exe is not in ..." | The two server programs are missing: copy them from the MapKit zip of the same release. |
| "Put your Combat Arms folder ... next to this file" | The folder is not beside `play_local.bat`, or it has no `Engine.exe` and `Game` inside. |
| The game does not get past the login screen | The server is not running. Look for its minimised window, then at `data\lobby.log`. |
| No bots come into the room | The room has a password or a weapon limit, or no bots were started (`play_local.bat 0`, or `dc-botclient.exe` is missing). What each bot printed is in `data\bots\logs\seat<n>.out`. |
| The bots stand still and do not shoot | They did not get the Combat Arms folder (`--rom`). |
| You took a newer game download | Take the bots zip and the MapKit zip of that release too, and replace the three other programs. |
| A server or bots window is left over | The launcher's own window was closed before the game. Close those two windows by hand. |
