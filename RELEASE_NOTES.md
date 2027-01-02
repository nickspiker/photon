# Release notes

Shipped versions are named by their minor number alone (v87); patch numbers belong to dev builds and never appear here.
The top section is always `## Upcoming` and collects what has landed on main since the last release. A deploy renames it to the version it ships as and opens a fresh `## Upcoming` above it.
The app shows the section for the version it runs, and the photon page on holdmyoscilloscope.com shows the newest few.
One sentence per line, however long; plain language for the person who installs it, not for the person who built it.

## Upcoming
- On a phone the Attest button sits clear of the keyboard; it used to touch the top row of keys.

## v168
- **`photon-cli on <device>` works between two Photons.** Every command sent to another of your computers was refused with "that device did not accept this one's signature". The receiving Photon checked the sender against the wrong form of a record it holds, so the check could never pass. Once past that, a request got no answer at all: the opening message reaches the other device by two paths, and the second copy threw away the session the first had opened. A request arriving twice the same way was answered "no such verb". The device being reached needs this version.

Built from photon d7d9f2dd · chameleon 54c7ce58 · chirp fdc25a82 · fgtw 01827e6a · fluor ce90a894 · fn-dsa-spirix f335c09d · ihi 7c5e5dba · kete 496d2e08 · limbus e6af94d9 · manifestus d782c78c · nunc 15936740 · opsin 7e7f6171 · pt 355c1f45 · rarangi d0399637 · spirix 8728742d · tapuwae b5dd9996 · tohu 99463900 · voca 00b134a5 · vsf 8e653f3f

## v167
- **The window can be driven from the command line.** `photon-cli view` says what the window shows, `show` opens the list, a conversation or a settings page, `scale`, `window` and `scroll` set the zoom, the window's size and place, and the open pane's position, and `frame` writes the window as drawn to a VSF image. All of it sits behind the same remote control switch.
- A beam that is turned off leaves the other screen: its last picture used to stay there for the rest of the wave. Both ends need this version.
- Adding a device says why nothing happens. A new device that hears one of yours still on a Photon from before v164 tells you to update that one first, and a tap that finds no request says so. Both used to stay silent.
- On Android an update that needs your OK asks for it in a notification. With Photon closed the phone never showed its confirm, so the update waited unseen and the phone stayed on an old version.
- On ferros, opening Photon asks for the network and for your identity. It used to ask for neither and wait on "waiting for your identity" with no way forward but its card.
- On Android one press on Attest attests. The first press used to only close the keyboard.
- The remote shell switch works: a press on it was taken as a press on Lock, so it locked the device and never turned the shell on.
- **Save a file or a wave from the command line.** `photon-cli files <conversation>` lists a conversation's files, and `photon-cli save <conversation> [n]` saves one to Downloads; a wave recording is exported as WAV, or as VSF with `--as vsf`. `photon-cli read <conversation>` marks one read, and a wave now shows in the listings with how long it ran.
- **A wave export that cannot finish says so.** Exporting a wave could end with no file and no word. Every way it can stop now shows that the save failed and writes the reason to the log.

Built from photon 01ab955d · chameleon 54c7ce58 · chirp fdc25a82 · fgtw 256b4d5c · fluor ce90a894 · fn-dsa-spirix f335c09d · ihi 7c5e5dba · kete 496d2e08 · limbus e6af94d9 · manifestus d782c78c · nunc 15936740 · opsin 7e7f6171 · pt 355c1f45 · rarangi d0399637 · spirix 8728742d · tapuwae b5dd9996 · tohu 99463900 · voca 00b134a5 · vsf 8e653f3f

## v166
- **A tuhinga you send can be opened.** A Markdown file sent as a tuhinga arrived as a row with no preview and nothing to tap. It is now a tile showing its first words, and a tap opens it in the reader.
- **The command line reads and sends from the Photon you have open.** `photon-cli` used to need a second, windowless Photon. The one you are looking at now answers it. `photon-cli conversations` lists every conversation, groups included, `photon-cli photons --today` shows today's photons across all of them with who wrote each and when, and `photon-cli send` reaches a group as well as a person, with words or with a file (`--file`). `--yesterday` and `--days N` pick a time range. It comes with Photon on Linux and macOS as `photon-cli` (or `photon cli` on an install that only updated), and it is off on every machine until device remote control is switched on there (Security page).
- **On ferros, Photon opens before it has the network.** A first start on a ferros phone, before the network permission was switched on at Photon's card, used to end in a crash. Photon now opens, says the permission is missing, and waits for it.
- **A group's picture shows its people.** A group with no picture of its own wears a pie of its members. Each slice is now that member's real picture where you have it, and their colours where you do not.
- **Invited back into a group you left.** Someone who had left a group never saw a new invitation to it: the invitation arrived and was filed away without a word. It now shows like any other, and joining brings the group back on all your devices.
- **Mac notifications are Photon's own.** They used to arrive under Script Editor's name, and clicking one opened Script Editor. They now carry Photon's icon, and a click opens the conversation it is about. macOS asks once whether Photon may send notifications.
- **Your devices from the command line.** `photon-cli devices` lists your fleet, and `photon-cli on <device>` asks one of your other devices for its log, runs a command in its shell, or restarts Photon there. It works only between your own devices, only while you are signed in on both, and only where Device remote control is on (Security page; off unless you turned it on).
- **Several files dropped on a sibling at once.** A file dropped on one of your own devices while another was still crossing waited its turn, and the receiving device took the wait for a stall: it asked for the whole file again and again and in the end gave up on it. A device that is still sending is no longer asked.
- **Photon opens in about a second.** With your identity already remembered, your contacts used to take five or six seconds to appear. The vault was checking its whole index while the launch read from it, so each read waited its turn behind the check, and nothing could be saved until the check was done. The check now waits for the launch's reads and runs behind them, and the first thing Photon saves no longer waits for it: it is written at once into space the vault already recorded as free. That shows from the second launch on. The list itself, with its names and faces and the window's place and size, is kept as one small page that is rewritten whenever it changes, so a launch draws it from two reads while everything else loads. Names and pictures arrive together in the first frame, and your conversations a moment after. A two second wait on the security chip and a wait for the screen to be told the vault was open are gone too.
- **Two people who add each other apart now both finish.** If one of you added the other while they were already on the network, or the two adds started at different times, the first could sit waiting. Each side now answers the other, and arming an off-grid add calls out again.
- **A finished key exchange stays finished.** A late copy of a friend's first offer could restart an exchange that had already completed. It is now recognised as old and left alone.
- **Messages that arrive late are kept.** A message that arrived behind newer ones could be dropped as already seen. It is now stored unless it really is held.
- **Catching a device up no longer floods the relay.** A device copying history thru the relay sent every queued message at once and waited out each one that failed. It now sends one at a time per device and rests after a failure.
- **A group member with no known address is looked for at once.** Sending to a group where one member's address is unknown asks your friends' phonebooks then, not at the next round.
- **Many conversations no longer stall the keep-alive.** With enough conversations, the reply that keeps a path open grew past what one packet holds and stopped going out. It is now split across replies.
- **The remote shell has its own switch.** Remote control used to include running commands from your other devices. Running commands now has a switch of its own on the Security page, beside remote control, turned on with your handle like the others. It is OFF after this update even where remote control is on, so turn it on at each device you run commands on. Every command is written to that device's log, the page names any device that has a shell open, and switching it off ends those shells.

Built from photon aeb69ded · chameleon 54c7ce58 · chirp fdc25a82 · fgtw 45d4bd58 · fluor ce90a894 · fn-dsa-spirix f335c09d · ihi 7c5e5dba · kete 496d2e08 · limbus e6af94d9 · manifestus d782c78c · nunc 15936740 · opsin 7e7f6171 · pt 355c1f45 · rarangi d0399637 · spirix fdfc67aa · tapuwae b5dd9996 · tohu 99463900 · voca 00b134a5 · vsf c49f308f

## v165
- **Tuhinga.** Attach a Markdown file and Photon shows it laid out, with headings, lists, tables and code, and asks whether to send it as a tuhinga (VSF's own written document) or as the file it is. A tuhinga someone sends you opens in the reader.
- **Where your vault's key salt lives.** The Vault page says whether this device's security chip holds it, or the vault itself.
- **A contact no longer shows as ended by mistake.** A launch that read a contact's devices before the network had answered could mark that person as having ended their identity, and the mark stayed. It is not made on that evidence now, and a contact whose devices still answer is read again and restored.
- **A device behind a closed router finds a direct path again.** A device with no open port and nobody yet reaching it never told anyone where it was, so everything to it went thru the relay, slowly. It now uses the address the network saw it at.
- **Two people stuck on different keys repair themselves.** When one of your devices took over the key exchange with a contact from another of yours, an unfinished repair was left behind and photons both ways were dropped. The device that takes over now finishes it.
- **Group invitations signed by a device you have since locked work again.** Your other devices sign those records anew, so the people you invited no longer refuse them.
- **The key exchange stays with one device.** Your devices passed it back and forth as they woke and slept. A device that hears nobody takes nothing, and a device that has just spoken is not counted as gone.

Built from photon e91c3c5b · chameleon e4fc8805 · chirp fdc25a82 · fgtw 3b0930ef · fluor a115ed58 · fn-dsa-spirix f335c09d · ihi 589c3e89 · kete c254e0fb · limbus e6af94d9 · manifestus e9a2537a · nunc 15936740 · opsin 6013e0a3 · pt 5a3cae77 · rarangi b04c0097 · spirix fdfc67aa · tapuwae 8ee062fa · tohu 99463900 · voca 00b134a5 · vsf 51cba5b6

## v164
- **Update every device.** This release changes how Photon devices sign what they send each other and which keys they sign with. A Photon from before it and one from after it cannot exchange photons, so a contact shows as offline until both sides have updated.
- **Every frame is signed whole.** Pings, photons and their confirmations each carry a signature over everything in them, the time included, so a captured frame cannot be replayed later or altered on the way.
- **Keys move to a new post-quantum signature.** At its first launch each device makes a new lattice key and tells its fleet; your identity and your contacts stay as they are, and nothing is asked of you. A device that has moved no longer accepts its old key.
- **Your contact card.** The fields on the You page are kept with your identity and carried by your contacts, each one sealed so a contact reads only what you shared with them.
- **Number base and language follow you.** They belong to your identity now, not to Photon, so every device and app of yours shows the same.
- **Storage is sealed by the device itself on Android and Mac.** The secret that seals this device's storage moves into the Android Keystore, or onto the Mac's own volumes, once Photon has read the same one on two launches. Erasing the device from Security then destroys it there.
- **A spare release key.** Photon now carries a second key for checking updates that has never been used. If the first is ever lost or exposed, one release signed by the spare moves every Photon over to it, with nothing for you to do.
- **A device records its hardware when it changes your fleet.** Removing, locking or unlocking a device now notes which hardware made the change.
- **A crash on asking a contact for an address thru the relay is fixed.**
- **Nobody is forgotten after a week.** Photon used to drop a person's or device's address from its phonebook once it had not been heard from for seven days, so someone away for longer could become unreachable until a server was asked again. Nothing is dropped for its age now.
- **The node count is who answers.** The number in the title counted every device heard of in the last week, online or not. It now counts the devices that have answered since your network came up, and starts again when the network changes. About shows how many people and devices your phonebook holds.
- **sudo over the bridge.** On a Linux or Mac computer, Security has a new switch, "root for remote commands". Turn it on, type the computer's administrator password once, and a command you send it from another of your devices can use sudo from then on. Each such command is signed by the device that sent it, and the switch is off until you turn it on at that computer.
- **Photon on ferros reaches the network again.** On a ferros phone Photon could not talk to fgtw.org at all, so adding a contact answered "not found" and a log could not be sent.
- **A search that cannot reach anyone says so.** With no connection, adding a contact used to answer "not found"; it now says the connection failed.
- **Files look like files.** A file sent in a conversation shows as a tile with a page icon, its name and its size, and text files show their first lines, light on dark.
- **Text files wrap in the reader.** Notes and other prose wrap to the window; code keeps its long lines and scrolls sideways.

Built from photon bef77b1b · chameleon e4fc8805 · chirp fdc25a82 · fgtw 46683194 · fluor a115ed58 · fn-dsa-spirix f335c09d · ihi 589c3e89 · kete c254e0fb · limbus e6af94d9 · manifestus e9a2537a · nunc 15936740 · opsin 24fd6d5e · pt 5a3cae77 · rarangi b04c0097 · spirix fdfc67aa · tapuwae 8ee062fa · tohu 99463900 · voca 00b134a5 · vsf 61c966d6

## v163
- **Quit and Kill really end Photon.** With Photon set to start with the computer, shift+close and Security's Kill ended the window but a background copy came straight back, with a tray icon that would not open anything. Both now stop it fully, and the next launch starts the background copy again.
- **A quit forgets you unless auto-attest is on.** With "Auto-attest on reboot" off, shift+close now takes your session with it, so the next launch asks for your handle. With it on, Photon comes back attested as before. Updates and restarts Photon makes by itself still resume.
- **The handle boxes on the Security page answer you.** A wrong handle showed nothing at all and looked like a press that had not landed; it now says the handle did not match, says "Checking the handle…" during the second the check takes, and Enter works as the button.
- **A wrong handle at attest is told so.** On a device that already has an identity, another handle used to answer "this device already carries an identity"; it now says the handle is not this device's identity.
- **Attesting is quicker.** Two slow key steps ran one after the other; they now run side by side, taking a couple of seconds off on a desktop.
- **Your settings load without a network.** After typing your handle offline, the number base, language and zoom stood at their defaults until a connection came back. They are now read from this device at once.
- **Photon opens without freezing on a slow disk.** The first read of this device's storage ran on the screen's own thread, which could hold a phone's launch screen still for many seconds; it now runs beside it.
- **Device remote control is one switch, off by default.** Security has a single switch for this device answering commands from your other devices and from the command line here. It turns on or off only after you type your handle, and while it is off the command line answers nothing but its status.
- **The command line takes no handles.** It no longer attests or adds contacts, so a handle is never typed into a shell where its history would keep it. Contacts are picked by their name or their place in the list.
- **A storage repair says what it repaired.** When the two copies of this device's storage disagree at open, the log now records which copy was restored from which, for the rare report of a "storage degraded" banner.
- **A conversation whose two sides drifted onto different keys heals itself.** If a friend's device had moved to newer keys that none of your online devices held, each side waited for the other and every photon both ways was silently dropped, even over a direct connection. Photon now re-keys that friendship once it has checked your own devices.
- **The compose box cursor waves at both ends.** In a conversation it only ever showed its top wave and went dark between; it now alternates like every other text box.
- **A group with a member who is not answering no longer spins.** Rows waiting behind it were retried every frame, costing CPU and battery; they now wait for the answer that frees a slot.
- **macOS stops asking for the microphone, camera and local network at every update.** Photon's Mac builds were not carrying their signing certificate, so macOS treated each update as a new app. From this release they do. You will be asked once more, for the last time.
- **Photon in the background does everything Photon on screen does.** With no window open (a phone in your pocket, or the headless daemon) it now also copies new conversation state to your other devices, publishes its own address when it moves, and runs the history catch-up. These ran only while the app was on screen.
- **A Mac that grants the microphone for the first time mid-ring is heard.** macOS could hand Photon a dead microphone right after that first permission; Photon now notices within a second, reopens its audio, and if that still fails tells you on the wave screen to quit and reopen.
- **Echo on a phone whose own voice processing lets the far voice thru.** When the connect sweep shows the phone's canceller leaving most of the speaker in the mic, Photon now ducks and lowers the far voice itself instead of trusting the phone. A growing echo on a Samsung loudspeaker was this.
- **The screen decides the speaker on Android.** Wired and Bluetooth come first as always; otherwise a wave plays on the loudspeaker while the screen is on and on the earpiece while it is off, and switches when you press the power button mid-wave. A route you pick with the pill holds until the next screen change.
- **Rings on the lock screen (Android 14 and up).** If Android has full-screen notifications switched off for Photon, a ring cannot reach the lock screen; Photon now opens that switch for you the next time you are in the app.
- **A wave with Save beam video on no longer shows as a beam.**
- **Windows forgets your session when the computer restarts, like every other platform.** Before, a Windows restart came back already signed in whatever the auto-attest setting said. Sleep and hibernate still bring you back where you were.
- **A photon to a friend you can only reach thru the relay is confirmed right away.** The confirmation used to try the dead direct path first; it now comes back the way the message went.
- **Photon refuses to start over data it cannot read.** If this computer's security chip stops answering, you see the red storage warning instead of an empty contact list written over the real one.
- **Library security fixes.** Three libraries Photon builds on moved to releases with their reported flaws fixed, and the post-quantum key exchange now checks every key it is handed the way the standard requires.
- **You can leave a wave or beam without ending it.** The ‹ Contact button, Escape or the back gesture tuck the call into a bar at the top, and the rest of Photon is yours: go back to your contacts, open anyone, send a pigeon or a file. A beam shows a small live picture in the bar. Tap the bar to bring the call screen back; if the call ends while you are elsewhere, you stay where you are.

Built from photon c66e8065 · chirp fdc25a82 · fgtw dffa71cd · fluor e6e508d3 · ihi 7e27be3f · kete cc87fe8f · limbus e6af94d9 · manifestus 01f367ff · nunc 15936740 · opsin b748b7ea · pt 0f82747e · rarangi 387b44ab · spirix ae593be3 · tapuwae 8ee062fa · tohu cb89d42c · voca 00b134a5 · vsf 66bc9013

## v162
- **An automatic update waits until you are done.** The restart into a new version holds off while you are using Photon (two minutes past your last press or key) or a photon you sent is still unconfirmed, as it already did for a wave or a key ceremony, and a toast says it is coming.
- **The Ideas page is now Improvements.** Same page, same ideas and fixes, a plainer name in the menu.
- **Android: a corrected word applies.** Picking the keyboard's suggestion for a word now replaces the word in the box, where before the box kept what you had typed.
- **Windows: the orb beside the clock has soft edges.** It is drawn with its real transparency now instead of a hard cut-out.
- **Windows: no more garbled background after the screen changes size.** A change of resolution or scaling used to leave old pixels in the wrong places until the whole window was repainted; the window now repaints whole at once.
- **An idea says where it came from.** Each idea or fix you send carries the platform and the Photon version it was sent from, so a fix is never ambiguous about the device it was seen on.
- **A wave aims at the address that already reached you.** The signal that opened the wave came from the other device's real address, so media goes there first, instead of to a public address that may be a dead end from inside the same network.
- **A wave keeps the path that is working.** When the other side's packets arrive from two of its addresses by turns, yours no longer re-aim with every turn; they move only once the path they are on has gone quiet for a second.
- **The raw audio rung waits for a clean link.** Plaid, the uncompressed top rung, is no longer entered while any loss shows in the last few seconds.
- **Linux: a wave finds a working microphone and speaker.** When the default audio device gives no configuration (Emma's desktop 2026-11-30: a 47 s beam sent and played nothing), Photon now tries each listed device in turn and says in the log why the default failed.
- **A friend whose device cannot read you no longer costs a lane every few minutes.** When a fresh lane goes unanswered and nothing at all arrives from the friend, Photon holds the lane and says so in the log instead of rotating it again and again; the first photon or confirmation from them lifts the hold.
- **History is re-walked only when the other side's digest changes.** A full resync that found nothing new against the same testimony used to repeat every two minutes for hours.
- **The attest screen keeps moving while your handle is proved.** The wave under the logo used to stop dead for the proof (so the proof could have every core); it now moves at a gentle rate in its own band, which costs the proof almost nothing.
- **Your identity space is version 1.** Its facts are now named by keyed hashes from one registry instead of numbers. Each device converts its copy once at its first run, carrying the person key across with its original stamp and nothing else, so nothing is minted anew. Update a person's devices close together: a device still on the old build keeps writing the old document, which the new ones no longer read, until it updates.
- **Ghost devices leave the Fleet page on their own.** A key your device replaced in a root conversion no longer shows as a retired device, and its name follows to the new key; a device you locked out is listed on the Security page alone. What remains in the retired list is a device that truly left and still awaits your Release.
- **Your vault seals under a domain key.** Every value Photon keeps on this device is re-sealed once, in the background after you sign in, under a key made from a memory-hard root of your identity and a salt this device minted; nothing moves and nothing is re-typed, and the first sign-in after the update takes about a second longer for the root. This is the ground for apps sharing one identity on a device without reading each other's data.
- **The vault's salt lives in the security chip on Linux and Windows.** Where the chip answers (a TPM this user may reach: the tss group on Linux, any user on Windows), the salt that keys your vault is held by the chip and never written to disk; the salt from the first conversion is retired once the values have re-sealed. Removing Photon from a device destroys the chip's salt first, so what the disk still holds is dead.
- **A fresh install attests even when its first look at fgtw.org failed.** A device whose network came up a moment late used to read "fgtw.org is not reachable (peers only)" until something changed its network; it now looks again the moment it needs the seed.
- **Devices find each other on IPv6-only networks.** A device with no IPv4 address, such as a Windows machine on a hotspot with only a link-local address, is now heard, answered and joined over the LAN: the discovery group is joined and sent on every interface, and a beacon's IPv6 source is kept whole.
- **A file or photon no longer stalls when the path back is dead.** When your device can reach a friend's but theirs cannot answer directly, the receiver's acknowledgements now also ride the relay on their second attempt, so the transfer finishes instead of timing out after 30 seconds.

Built from photon 55107d59 · chirp fdc25a82 · fgtw 485b90e2 · fluor 97ea1bf7 · ihi 92796ee6 · kete 35c82b90 · limbus 30ab5cc3 · manifestus b737024c · nunc b518ad11 · opsin 329351d3 · rarangi 387b44ab · spirix 35d57456 · tapuwae 8ee062fa · tohu a39e9fb8 · voca 04dcf2df · vsf ee3886c4

## v161
- **Photon works with fgtw.org down.** Your devices answer first for everything they hold: the fleet key, the fleet record and its changes, your settings, your picture and your friends' pictures, your public address after a network move. fgtw.org is read only while it answers, and only when no device of yours can answer instead, and a change made with it down reaches your other devices directly and is mirrored there when it is back. The orb turns green when any device answers, not only when fgtw.org does.
- **Adding a device works without the internet.** A new device asks the devices on its own network whether your handle has a fleet before it asks fgtw.org, so two devices on the same Wi-Fi can be joined with the internet down.

Built from photon ba4f2e18 · chirp fdc25a82 · fgtw a8b4ced2 · fluor 28fc1551 · ihi 92796ee6 · kete c712e071 · limbus 30ab5cc3 · manifestus b737024c · nunc b518ad11 · opsin 9ff95017 · rarangi 387b44ab · spirix 35d57456 · tapuwae 8ee062fa · tohu 90ffb986 · voca 04dcf2df · vsf ee3886c4

## v160
- **The contacts screen counts the devices that answer.** Its title says how many devices your phonebook has heard from lately, yours and everyone else's, as nodes, instead of how many people.
- **Adding a device finishes even when the two are on different networks.** Your other device's pick, the fleet's record and its key now reach the new device over the internet, where before they could be sent to nowhere and the new device waited forever.
- **A new device that has been added stops waiting.** If one of your devices talks to it before the fleet's record arrives, the new device asks that device for it, and turns green.
- **Photon on ferros starts again.** The build that stopped at launch on ferros phones is fixed.
- **ferros sees every part of Photon's screen.** The phone's display knows where each of Photon's buttons and fields is, not just one flat area.

Built from photon 5d355542 · chirp fdc25a82 · fgtw 8a1fea4d · fluor 28fc1551 · ihi 92796ee6 · kete c712e071 · limbus 30ab5cc3 · manifestus b737024c · nunc b518ad11 · opsin 9ff95017 · rarangi 387b44ab · spirix 35d57456 · tapuwae 8ee062fa · tohu 90ffb986 · voca 04dcf2df · vsf ee3886c4

## v159
- **A new device reaches your other devices wherever they are.** After your yes, the new device hands its request to every device of yours over the internet as well as the network it is on, so a phone on mobile data beside it can still add it with a Bluetooth pick, a tap or its words.
- **Photon never sends you to the bootstrap.** The "look thru fgtw.org" buttons are gone; your Fleet page reads fgtw.org by itself, only when nothing nearby or online has offered a device.
- **A device that is still joining can send its log.** The join screen has a line to send this device's log, so a join that does not finish can be read from both ends.
- **Computers hear and are heard on every network they are on.** Photon listens for and announces itself on each network a computer is connected to, not just the one its default route uses, which on Windows is often a virtual adapter.
- **Every device keeps the whole phonebook, your friends first.** When your address changes, every device in your phonebook hears it at once, and a device that moves networks says so straight away.
- **Friends on your own network are reached directly.** A device behind the same router as you is reached at its address on your network, a network address from somewhere else is never tried, and a temporary IPv6 address is never published.
- **Large messages that fall back to a direct connection arrive.** A transfer that could not get thru as packets and fell back to a direct connection is now read and delivered, whatever kind it is.
- **The friend search box shows how the search went.** It glows yellow while a search is out, then green or red with the result.
- **Glows reach as far as their light does.** The orb's glow, the wordmark's and the press halos fade smoothly instead of stopping at an edge.
- **Photon on ferros streams beams and takes the microphone.** A beam plays on ferros, an incoming wave rings, and your voice goes out from the phone's microphones.

Built from photon 57a9a5db · chirp fdc25a82 · fgtw 8a1fea4d · fluor f0c67ed3 · ihi 92796ee6 · kete c712e071 · limbus 30ab5cc3 · manifestus 48dfb168 · nunc b518ad11 · opsin 9ff95017 · rarangi 387b44ab · spirix 35d57456 · tapuwae 8ee062fa · tohu 90ffb986 · voca 04dcf2df · vsf ee3886c4

## v158
- **Your name and picture are signed by you.** Your preferred name and picture are now signed by your own identity, not by a key anyone who knows your handle could work out, and they live with the rest of your identity on every device of yours.
- **A friend's name and picture survive their new keys.** When a friend's devices move to new keys, the name and picture they signed stay on your screen.
- **The fleet key turns over when a device leaves.** The moment one of your devices leaves the fleet, the rest move to a new key, and nothing is wiped from a device before it has attested.
- **A fleet of one can add again.** A single device whose fleet key opened only for devices that had already left now makes a fresh key, so adding your next device no longer waits forever.
- **The same phone is not an old device.** A device that is still in your fleet under a newer key no longer shows as a retired device of yours.
- **The new device turns bright green when it is picked.** As soon as your other device picks it, the whole screen turns green, as the question on your other device says.
- **Your groups follow you to a new device.** A device you just added gets every group at once, and a device that holds a group but not its keys asks a member for them.
- **Less echo on Android speakerphone.** When the phone's own echo canceller is in charge, Photon gives it the sound it needs to cancel, and takes over if it hears the canceller letting your friend's voice back through.
- **Windows starts without flashing windows.** No command windows pop up while Photon starts or works.
- **"copied" stays on the message you copied.** A message that arrives after you copy no longer says it was copied.
- **Links open in a selected message.** Tapping a link works whether or not its message is selected.
- **Photon on ferros plays a wave.** A friend's voice in a wave plays through the phone's speaker on ferros.

Built from photon aa5972ce · chirp fdc25a82 · fgtw 52060ea3 · fluor a74cc168 · ihi 92796ee6 · kete c712e071 · limbus 30ab5cc3 · manifestus 48dfb168 · nunc b518ad11 · opsin 9ff95017 · rarangi 387b44ab · spirix 35d57456 · tapuwae 0bc864d7 · tohu 90ffb986 · voca 04dcf2df · vsf ee3886c4

## v157
- **The Security page is the same on every device.** Lock, then revoke or reinstate each of your other devices, then shred, then unbind this device, in that order and in the same words as Photon on ferros, and every button is lower case.
- **Shredding and revoking ask for your handle.** Shred and unbind ask you to type your handle under the button; revoking or reinstating another device signs this one out and asks for your handle on the attest screen, and acts only when it matches.
- **A beam is called a beam.** A video wave shows as a beam in your history, and replaying one fetches its video from whichever of your devices holds it.
- **A computer finds its own vault again.** A desktop that came back up on its old machine key after moving to its hardware key moves back when you attest, and Photon never deletes the vault it is not using at that moment.
- **The join question's yes button shows its words again.**
- **Photon on ferros installs from kists.fgtw.org.** Each version is published there under its own fingerprint.

Built from photon a5b42a40 · chirp b01db995 · fgtw af8349ac · fluor 1b64f9d1 · ihi 92796ee6 · kete c712e071 · limbus 30ab5cc3 · manifestus 48dfb168 · nunc b518ad11 · opsin 29b686d0 · rarangi 387b44ab · spirix 35d57456 · tapuwae 0bc864d7 · tohu 7df2ac9b · voca 04dcf2df · vsf ee3886c4

## v156
- **New versions reach you through your own devices and friends.** When one of your devices or a friend's learns a release is out, it hands the signed release on to the others it is connected to, and each one checks the release's signature itself before it updates, so an update no longer waits for a server to ring.
- **Adding a device works again, by tap, by Bluetooth, or by its words.** The new device's request now reaches your other devices on the same network, and the fallback through fgtw.org no longer refuses phones that carry a hardware plate.
- **A new device asks before it says anything.** Type your handle once and tap attest; only if the handle is taken does Photon ask whether this is really you, and only after your yes does it ask your other devices.
- **Your devices hear a new device only while you are looking.** A request to join shows on a device of yours only while its Fleet page is open, so someone typing your name elsewhere cannot make your phone light up.
- **The words are there when you need them.** "Not in range?" shows the device's words to copy or dictate, and sends the request through fgtw.org when none of your devices are nearby.
- **Releasing a device asks for your handle first.** Settings, Security, Release now asks you to type your handle before anything is sent, then signs the device out; on Android, Photon then closes with nothing of yours left on it.
- **Your devices agree on one fleet key.** When one of your devices moves to a new key, the others now pick it up, from that device first and from fgtw.org only if it does not answer, and never fall back to an older one.
- **A locked device never gets a key.** Moving a phone onto a new hardware root no longer hands the fleet key to a device you locked out.
- **Unread is a solid magenta dot.** On every platform, an unread conversation shows a magenta dot at the upper left of the picture, and the taskbar, tray and Dock icons show the same dot.
- **The delivery ring says who has your message.** Your part of the ring stays black until your other devices hold the message, then turns your own grey; each friend's part turns their bright colour when they have it.
- **Contacts show up first.** Your contacts appear as soon as Photon opens, pictures and messages follow, and a row never waits on the drawing to show its picture.
- **A scroll puts hover out.** Scrolling clears the glow and bold under the pointer until you move it again, and a pinch leaves the background still under your fingers.
- **One clean background.** The background is one even field under the whole screen, with no seam between panes.
- **The connect and end sounds are quieter.** They now play well under the wave they overlay instead of louder than it.
- **Photon on ferros: settings from the orb.** The orb opens the settings, Back climbs back to them, and pages follow your finger across.

Built from photon 8a37eca0 · chirp b01db995 · fgtw 77855922 · fluor ee473739 · ihi 92796ee6 · kete c712e071 · limbus 30ab5cc3 · manifestus eb7f91ed · nunc b518ad11 · opsin 29b686d0 · rarangi 387b44ab · spirix 915a71a5 · tapuwae 0bc864d7 · tohu 7df2ac9b · voca 04dcf2df · vsf c0e92f35

## v155
- **Joining a group no longer waits on one particular device.** Whichever of the inviter's devices hears your join now lets you in, and all of their devices agree on the same new keys, so a join can no longer sit unanswered.
- **Every one of your devices follows up your invitations.** An invitation you send from any device is now known to all of them, so whichever device sees the person come online asks them again, instead of only the device you invited from.
- **Only people you invited can join.** Your devices let someone into a group only when one of them invited that person, or another of that person's devices is already in.
- **Two ways to remove a device.** A device you still have can sign itself out, which removes it and wipes its keys; a lost or stolen one is locked out from another of your devices, which also re-keys every friendship and group, one friend at a time as each comes online.
- **Taps go to what you see.** Whatever is in front on the screen now takes the tap, never something hidden behind it, and buttons answer across their whole shape.
- **Relay connections prove who they are.** Each device now proves its own key when it opens its relay connection, so nobody else can take its messages there.
- **Opening Photon no longer starts scrolled.** With a saved zoom, the contact list could open part way down; it now opens at the top, on Android as well.
- **Pictures show the moment they arrive.** A new picture for you or a friend now appears at once, instead of waiting for something else on the screen to change.
- **Photon on ferros: a layout for the round screen.** Your picture hangs at the top of the circle under the camera with its connection ring, unread messages show as a dot, Wave and Beam sit beside a friend's picture, and the settings pages turn with a sideways swipe under their title.
- **Photon on ferros: your devices fill it in.** It receives your friendship keys, your address book and your own picture from your other devices, so it reaches your friends without asking any server.
- **Photon on ferros: Back stops at your contacts.** Back steps up one page at a time and stays on the contacts screen instead of leaving Photon.
- **Photon on ferros: smoother scrolling.** Scrolling and flings now keep pace with the screen's 120 frames a second and redraw only the strip that changes.

Built from photon 59e2aca1 · chirp b01db995 · fgtw 97ec059e · fluor 7c538211 · ihi 92796ee6 · kete 8d5f11c1 · limbus 30ab5cc3 · manifestus add362f6 · nunc b518ad11 · opsin 595cf0c9 · rarangi 387b44ab · spirix 789ed623 · tapuwae 0bc864d7 · tohu 7df2ac9b · voca 04dcf2df · vsf 1255a074

## v154
- **Joining a group works even if your first answer got lost.** If your "join" never reached the person who invited you, you could see the members but never any messages, and tapping Join again did nothing; now the next invitation sends your join again, and you can always tap Join until you are in.
- **Friends' pictures stop disappearing.** When a friend's picture changed, Photon threw away the copy it had before the new one arrived, so pictures vanished one by one after restarts; now the old picture stays until the new one is ready.
- **Your devices share your friends' pictures.** If one of your devices is missing a friend's picture, it asks your other devices for theirs, and only your own devices ever pass a friend's picture along.
- **Signing in on a phone is faster.** The start screen now holds still while your handle is checked, so the check gets the phone's full speed.
- **Choose how much Photon keeps.** The Vault page now has an age limit and a size limit for wave recordings, beam video and files, set for this device or for all your devices, and it shows sizes in exact bytes.
- **Default pictures are made once and kept.** A contact without a photo gets its pattern drawn once and stored, so it no longer has to be drawn again every time the screen size changes.
- **Your identity survives a change of devices.** When your devices change the key they share, the key your identity rests on now moves to the new one too; before, it could be left locked under the old one.
- **Smoother scrolling.** A scrolling list now redraws only the part that changed.
- **Photon on ferros.** A Photon on ferros now receives your contacts and conversations from your other devices, sealed for it alone, and sends through them; it never holds your friendship keys, so removing it cuts it off.

Built from photon bf0c42e1 · chirp b01db995 · fgtw 67ef4455 · fluor ebfc14cb · ihi 92796ee6 · kete d04e2151 · limbus 30ab5cc3 · manifestus add362f6 · nunc b518ad11 · opsin 595cf0c9 · rarangi 387b44ab · spirix b12187fb · tapuwae 0bc864d7 · tohu 7df2ac9b · voca 04dcf2df · vsf 8602d074

## v153
- **Friends see your groups again after a device changes keys.** When one of your devices moved to a new key, the group records it had signed were refused by your friends, so a friend you invited could see the members but none of the messages; your devices now sign those records again with a current key.
- **Logs you send are for the developer only.** A log you submit is now sealed so only the Photon developer can open it, and it is filed under your identity so it can be found without you passing anything along; before, anyone who knew your handle could read it.
- **Scrolling past the top springs back.** A list pulled past its top now settles back like it does at the bottom, instead of sticking a few pixels out.
- **Signing uses far less memory.** Photon's signatures need about a third of the working memory they did, which avoids a crash on devices that give each task only a little.
- **Groundwork for Photon on ferros.** Photon now has a key of its own for you, the same on every one of your devices, so a Photon on ferros can join your other devices; nothing changes in how you use it today.

Built from photon 2484d12d · chirp b01db995 · fgtw a6df95e5 · fluor b3f68bb1 · ihi 92796ee6 · kete d04e2151 · limbus 30ab5cc3 · manifestus add362f6 · nunc b518ad11 · opsin 60ea6940 · rarangi 387b44ab · spirix b12187fb · tapuwae 5c462e1d · tohu 7df2ac9b · voca 04dcf2df · vsf 1b87e15d

## v152
- **Names and pictures stay put.** Your name and avatar now carry your own signature and the moment you set them, so every device keeps the newest one; an older or empty copy can no longer replace a friend's picture with the placeholder or wipe their name.
- **Messages reach friends who are online.** A message no longer waits for a direct connection that only looked like it worked: it also travels the backup route until the direct one has carried a message your friend confirmed, and a send that cannot go direct goes the backup way instead of nowhere.
- **"Not delivered" means not delivered.** A message your friend already received, by any route, now says so, and a message is only marked delivered when your friend's device confirms it.
- **Conversations stop going quiet for hours.** When two devices disagree about a conversation's newest encryption key, they now settle it the same way at once instead of talking past each other for a day.
- **Groups keep working after a restart.** A group with a message nobody had confirmed yet could become unreadable on a device that restarted; it now saves correctly.
- **Group waves and beams link everyone.** Members who are not friends with each other now see and hear each other too, not only the person who started the wave.
- **Beams look better and start sooner.** Someone who joins a beam late gets a picture straight away, the picture size follows each connection's real speed, and a busy connection makes the beam step down instead of stalling.
- **Adding a device finds it even when its words came first.** Words typed before the new device has asked are matched as soon as it does.

Built from photon 3aa5243c · chirp b01db995 · fgtw 39c516ae · fluor b3f68bb1 · ihi 92796ee6 · kete d04e2151 · limbus 30ab5cc3 · manifestus b154914e · nunc b518ad11 · opsin 60ea6940 · rarangi 387b44ab · spirix b12187fb · tapuwae 5c462e1d · tohu 7df2ac9b · voca 04dcf2df · vsf 1b87e15d

## v151
- **Adding a device asks before it adds.** Touching a nearby device only picks it: it turns bright green on its own screen, and Photon asks "Is your new device bright green?" with Yes and No; an NFC tap or the device's typed words still add it at once.
- **Adding happens in the background.** Once you say yes, Photon goes straight back to the Fleet page and finishes the add on its own, telling you when the device is in or why it could not be added.
- **Leaving your fleet is sturdier.** A request to leave that did not reach one of your devices is handed to it again as soon as that device is back, a departure under way survives a restart, and the device that left learns it is out at once instead of checking later.
- **Approving a departure no longer freezes the screen.** The signing and publishing run in the background.
- **The departure card says what approving does.** It names the device the way your Fleet page does and says that approving wipes it and frees its hardware, without assuming it is going to a new owner.
- **Messages at the edge of the screen fit.** Notices that were cut off on both sides now wrap onto more lines.
- **Text reads more cleanly.** Line breaks and ordinary punctuation replace the long dashes throughout the app, in every language.
- **Text is stored a little differently.** Letters and symbols you type every day, common emoji included, are unchanged; a few rare characters in older messages may now show differently.

Built from photon e1596e5c · chirp b01db995 · fgtw 0d53cb78 · fluor 02c209c2 · ihi 92796ee6 · kete 05552740 · limbus 30ab5cc3 · manifestus ccc5bda1 · nunc b518ad11 · opsin 60ea6940 · rarangi 387b44ab · spirix b12187fb · tapuwae 5c462e1d · tohu 7df2ac9b · voca 04dcf2df · vsf 1b87e15d

## v150
- **Updates carry three signatures.** Every update is now signed three ways, two of them built to hold up against quantum computers, and Photon checks all three before it installs an update or trusts itself at start.
- **Leaving your fleet is a yes or no.** When one of your devices asks to leave, your other devices show a notification and the Fleet page offers Approve or Deny; there are no words to type on either side.
- **Your fleet's record is kept by your devices.** If fgtw.org ever loses the record of which devices are yours, the next of your devices to check in puts back the copy it holds, instead of starting a new record with only itself in it.
- **Your contacts backup and your picture reach fgtw.org again.** Since an earlier change on the server, most devices had their contacts backup and picture uploads refused; they go through now.

Built from photon 178e7480 · chirp b01db995 · fgtw 70206beb · fluor 02c209c2 · kete 05552740 · limbus 30ab5cc3 · manifestus ccc5bda1 · nunc b518ad11 · opsin 60ea6940 · rarangi 387b44ab · spirix b12187fb · tapuwae 5c462e1d · tohu 7df2ac9b · voca 04dcf2df · vsf 83582de3

## v149
- **Signing in is quick and says what it is doing.** A device your own records already list opens straight away without waiting on fgtw.org, and the sign-in screen now tells you each step (proving your handle, checking this device, opening your vault) instead of a bare wait.
- **Your devices and friends are asked before fgtw.org.** Finding a contact you already know, catching up on where your friends are, and checking your own list of devices now ask your other devices and your friends first; fgtw.org is asked only when none of them can answer, or for someone nobody you know has met yet.
- **Typing a friend's handle finds them.** Typing a handle exactly in the people list now shows that friend whatever name you have given them, instead of showing nobody.

Built from photon 2fddddd6 · chirp b01db995 · fgtw a40b7eac · fluor 02c209c2 · kete 05552740 · limbus 30ab5cc3 · manifestus e440f725 · nunc b518ad11 · opsin 8b438307 · rarangi 4b910968 · spirix b12187fb · tapuwae 5c462e1d · tohu f109d653 · voca 04dcf2df · vsf 18e12c14

## v148
- **Your devices keep each other up to date again.** Settings, device names and the list of your devices are handed straight from one of your devices to the others, but anything too big for a single packet was being thrown away on arrival, so since the last update those changes only crept across through fgtw.org; they now arrive directly.
- **Long replies arrive.** A message too big for one packet, like the listing a remote command sends back, could vanish on its way between two devices on the same network, and everything sent after it waited behind it; those now arrive and nothing waits.
- **A device keeps its name when its key changes.** When a device moves to a new key (as desktops did with the last update), it now keeps the name you gave it instead of showing a made-up two-word name.
- **Security fixes.** A specially made key could pass a signature check for any message; signatures are now checked strictly, and messages from your devices and friends are read more strictly too. The libraries Photon uses for encrypted web connections and its internet time check are updated, closing published flaws that could let a hostile server slow, crash or mislead them.

Built from photon 5c9b22ee · chirp b01db995 · fgtw a40b7eac · fluor b6bea4e5 · kete 05552740 · limbus 30ab5cc3 · manifestus e440f725 · nunc b518ad11 · opsin ff2056fd · rarangi 4b910968 · spirix b12187fb · tapuwae 5c462e1d · tohu f109d653 · voca 04dcf2df · vsf 18e12c14

## v147
- **A missed message shows on the taskbar and tray.** When a conversation or invitation in your list wears the magenta unread ring, the Photon icon in the tray (and on the taskbar on Windows and many Linux desktops, or the Dock on a Mac) wears it too, and it clears when you have read them.
- **Desktops tie their key to their own security chip.** On a Windows or Linux computer whose security chip (TPM) Photon may use, the device key now comes from that chip, so copying a few readable files off the computer no longer lets anyone pose as it; the first start of this version moves the device over by itself, keeps you signed in, and needs nothing from you.
- **Adding a device asks for it to be beside you when anything looks off.** If more than one device asks to join your identity at the same time, only a device your other device can reach by Bluetooth or NFC can be added for that add, and Photon tells you that someone else may know your handle.
- **Phones moving to their new key stay signed in.** A phone still moving onto its newer device key keeps your session through the move instead of asking for your handle again.
- **Keys are kept tighter in memory.** Secret keys are wiped as soon as they are no longer needed, the long-lived ones are kept out of swap, and Photon no longer leaves a memory dump behind if it crashes.
- **The diagnostic log is private on shared computers.** On a computer with several accounts, the log folder can now be read only by you.
- **The background costs less to draw.** The moving background is made once and scrolled, instead of being drawn fresh for every frame.

Built from photon b812c486 · chirp b01db995 · fgtw b6470717 · fluor b6bea4e5 · kete 05552740 · limbus 30ab5cc3 · manifestus 91795a9b · nunc f2c0c226 · opsin ff2056fd · rarangi be4386cb · spirix b12187fb · tapuwae 5c462e1d · tohu f109d653 · voca 04dcf2df · vsf 9b9c2b1b

## v146
- **Photon talks to the internet far less.** Messages now go straight to your friend's device and use the fgtw.org relay only when there is no direct path; devices on the same network find each other without asking fgtw.org; your own devices hand each other your contacts, settings and drafts directly, with fgtw.org keeping only a sealed backup; and a dozen background checks that ran every few seconds whether or not you used Photon now happen only when something actually changes, which saves battery and data on phones.
- **Group invitations reach every friend.** An invitation, a join or the check that proves a new connection works could not be sent to a friend whose connection had been set up a particular way, and it failed silently; those now go through.
- **A reinstalled device gets its groups back.** Group history that your other devices hold now shows on a reinstalled phone, even when the group was started by a device of yours (or a friend's) that has since been replaced.
- **Leaving a recording stops it.** Going back from a wave or beam replay, or leaving its conversation, now stops the playback instead of letting it carry on in the background.
- **Windows: reopening from the tray shows the window.** Closing Photon to the tray and opening it again left an empty, invisible window that still took your clicks; it now draws as it should.
- **A maximized window stays maximized when the screen changes.** Changing your screen resolution with Photon maximized left it at the old size; it now fills the new screen.
- **Files sent from this version need this version or newer to open.** A photo or file you send is now named by the wrapper it travels in, so a friend or device on an older version cannot open it until it updates, which happens by itself; everything sent before keeps opening as it always did.

Built from photon 2553aae5 · chirp b01db995 · fgtw 6720b439 · fluor d1961d7c · kete 0f566864 · limbus 30ab5cc3 · manifestus 0822a954 · nunc f2c0c226 · opsin c20d6ad6 · rarangi be4386cb · spirix b12187fb · tapuwae 5c462e1d · tohu e5838375 · voca 04dcf2df · vsf 56905743

## v145
- **Updates no longer get stuck on "Restarting".** A downloaded update waited for every key exchange with your friends to finish, and one that had stalled could hold it for hours, so devices sat on an old version; an update now waits only for a wave, a beam or the few seconds a key exchange spends computing, and phones no longer put off the download for the same reason.
- **Pressing Update updates.** The Update button now switches to the new version straight away, even during a wave, and if the update is already downloaded it uses that copy instead of fetching it again.

Built from photon 5efc4dda · chirp b01db995 · fgtw 38010268 · fluor a321b6f9 · kete 0f566864 · limbus 30ab5cc3 · manifestus 0822a954 · nunc f2c0c226 · opsin c20d6ad6 · rarangi be4386cb · spirix b12187fb · tapuwae 5c462e1d · tohu e5838375 · voca 04dcf2df · vsf 56905743

## v144
- **Deleting text no longer closes Photon.** Clicking into the message box and then pressing Backspace a couple of times could make Photon quit on the spot, most often right after clearing a draft and switching conversations; the text boxes now keep their selection inside the text, and typing right after a click no longer selects the letter you just typed.
- **A friend you can only reach through the relay shows as online.** Your messages reached such a friend and their replies came back, yet their dot stayed grey, because your device kept trusting a direct route that a different device on the same address was answering for them; a route now belongs to the device that actually answered, so their presence checks go through the relay too and they show online while they are.
- **A friend whose phone changed keys is recognised again on its own.** When a friend's phone moves to a new key and your device does not know it yet, your device now re-reads that friend's list of devices the first time it hears from the new key, instead of refusing everything from it; a phone that moves its own key also tells its friends straight away.

Built from photon d4a31632 · chirp b01db995 · fgtw 38010268 · fluor a321b6f9 · kete 0f566864 · limbus 30ab5cc3 · manifestus 0822a954 · nunc f2c0c226 · opsin c20d6ad6 · rarangi be4386cb · spirix b12187fb · tapuwae 5c462e1d · tohu e5838375 · voca 04dcf2df · vsf 56905743

## v143
- **Phones update soon after a release, in your pocket.** A release notice now wakes Photon to check, download and install the update right away in the background, instead of waiting until you next pick the phone up.
- **A call outranks everything else your device sends.** While you are in a wave or a beam, catching up on history and sending files slow to a trickle on every connection, so they can no longer crowd out your voice on a slow line; chat messages still go straight through, and everything resumes at full speed when the call ends.
- **A reinstalled phone that never moved to its hardware key gets its identity back.** If a phone still on its old key was reinstalled, signing in said someone else already had the name, when that someone was the phone itself; the phone now recognises its own old key, moves the identity onto its new key, and signs in.
- **A phone tells you when it could not update itself.** If your phone's app scanner blocks Photon's automatic update, you now get a notification that opens the update so you can install it yourself in two taps, instead of quietly staying on an old version that stops reaching your friends.
- **A group invitation follows a reconnected friend.** When a friend who reinstalled reconnects with you, any group you had invited them to is offered again straight away, instead of waiting for them to go offline and come back.

Built from photon b8d53344 · chirp b01db995 · fgtw 47f96b4b · fluor f7d49260 · kete c8890619 · limbus fb38f5fc · manifestus d641cc69 · nunc f2c0c226 · opsin da179929 · rarangi be4386cb · spirix b12187fb · tapuwae 35b7e600 · tohu 711cac0a · voca 04dcf2df · vsf c5c1164c

## v142
- **Updates no longer interrupt a wave.** A new version used to download quietly and then install the next time Photon came on screen, which could be five seconds into a call; phones now install it in the background as soon as it arrives, never while a wave or a new connection is under way, and computers hold the switch until the wave ends.
- **A friend who reinstalled can reconnect with you on their own.** When a friend whose app lost everything adds you again, your device now answers their request instead of ignoring it, because it still remembered the friendship; before, they waited forever on "waiting for you to add" while you were told they were already in your contacts.

Built from photon 19b71063 · chirp b01db995 · fgtw 47f96b4b · fluor f7d49260 · kete c8890619 · limbus fb38f5fc · manifestus d641cc69 · nunc f2c0c226 · opsin da179929 · rarangi be4386cb · spirix b12187fb · tapuwae a0b377ec · tohu 711cac0a · voca 04dcf2df · vsf c5c1164c

## v141
- **A phone that moved to its new hardware key keeps a way back to its fleet key.** The move now hands the new key its own sealed copy of the fleet key, and a device that holds the key but finds no copy sealed to itself writes one at its next start; without that, wiping or reinstalling such a phone lost its contacts, picture and name for good.
- **A reinstalled phone no longer comes back as a different device.** When a fresh install could not read the phone's secure hardware identity on its first start, it quietly fell back to the old-style identity, which looked like a new device to the rest of your fleet; it now waits and tries again at the next start instead.
- **An invitation reaches a friend who was offline when it was sent.** A group invitation used to go out once and vanish if the friend's phone was off at that moment; now the device that sent it offers it again the moment that friend comes online, until they join or decline.
- **A friend whose only device changed its key is recognised again.** A device that moves to a new key, or a fleet that adds one, now hands its updated device list to every friend's devices straight away, and a computer that hears from a key it does not know re-checks the friend's list with the directory; before, the friend's messages and group joins were silently refused as a stranger's until something else happened to refresh the list.
- **More hardening from the security review, across the board.** A friend's device list is now adopted because its chain grew, never because a stamp on it says it is newer; an app on a phone can no longer make Photon answer a wave or jump to a conversation by sending it an intent; the network listener checks a stranger's frame once, cheaply, before doing any heavier work on it, and no longer writes every bad packet into the log; the router discovery talks only to the real gateway; file reads, update downloads, picture decodes and recording parsers all check sizes before they allocate; the vault refuses to be opened by two programs at once; and the pairing-word, image-metadata, RAW, time-service and number-formatting libraries refuse malformed input instead of looping, panicking or over-allocating.

Built from photon 44f2ac78 · chirp b01db995 · fgtw 47f96b4b · fluor f7d49260 · kete c8890619 · limbus fb38f5fc · manifestus d641cc69 · nunc f2c0c226 · opsin da179929 · rarangi be4386cb · spirix b12187fb · tapuwae a0b377ec · tohu 711cac0a · voca 04dcf2df · vsf c5c1164c

## v140
- **Your other devices can no longer run commands on this one until you say so.** The bridge shell now has a switch on each computer's own Settings → Security page, off until you turn it on there; a command sent to a computer with the switch off is answered with a note saying so instead of running.
- **A forged packet can no longer silence a wave.** Someone on the network who guessed one packet's check could make a wave go dead for its whole length; the receiver now waits for a second packet before trusting a jump ahead, and a wave survives up to a minute of silence rather than eighteen hours, which is also what bounds the damage.
- **The installer checks what it downloaded before running it.** The install script carries the fingerprint of every binary and of the launcher it installs, checked on your machine first; until now it asked the downloaded program to vouch for itself.
- **Several more fixes from the security review.** A picture's per-reader key slot is sealed with a fresh random nonce each time it is republished; the session a phone or Mac keeps across an app restart is sealed under the device as well as the boot; the time service no longer tells each time server which other servers it asked, and keeps no more than a few answers from any one network or country; a file whose decoding ended Photon is not decoded again on the next launch.

Built from photon 7ab30f7f · chirp b01db995 · fgtw 5025da9d · fluor b7bbb3da · kete c55fed6b · limbus 2dd2f912 · manifestus c4e8532b · nunc f2c0c226 · opsin 890f235c · rarangi be4386cb · spirix 013c8636 · tapuwae a0b377ec · tohu 6ed392da · voca 38639dc2 · vsf c5c1164c

## v139
- **Android phones now carry a plate that survives a factory reset.** A phone's name on the network now comes from a value burned into its secure hardware at the factory and read on the phone itself, never from a server, so a wiped phone is still recognised as the same phone when it comes back; its key still changes with a wipe, so you pair a wiped phone again from another device as before. A phone already set up moves itself onto the new key the first time it runs with its identity live, then closes once, and asks for your handle again when you reopen it.
- **A locked-out device stays locked out, even after a factory reset.** Each device now tells your fleet its hardware plate, a name burned into the device that a wipe does not change (Android phones, and Linux computers whose user may use the security chip); a device you have locked out can no longer be wiped and brought back as a new device, into your fleet or anyone else's, until you unlock it or remove it, and a device you remove or hand on is free to be set up again by its new owner. Update every device: an older version cannot read a fleet once one of its devices has published a plate, and friends on an older version cannot check your devices until they update too.
- **Sign in with no internet.** A device that has signed in before now signs in again from what it already holds, even with no connection at all; it talks to the other devices and friends at the addresses it remembers, and tells the directory when it can reach it. Only a brand-new name still needs the directory the first time.
- **A file copy between your own devices no longer gets stuck.** When a device asked a sibling for a file at the moment that sibling was still receiving it, the sibling sent only the file's table of contents and the asker waited on it for good; the asker now notices the stream has stopped and asks again for what is missing.
- **Security fixes from a code review.** A message can no longer run commands on Windows through a notification or a link; a file someone sends can only ever be saved into the folder you save to, whatever its name says; and several crafted messages that could crash Photon (a bad key during a new connection, a bogus transfer announcement, a broken picture or a song that decodes to hours of audio) are now refused or handled safely.

## v138
- **Groups can have a picture.** Open a group's Manage page and drop a picture on it (on Android, tap the big circle to choose one); every member sees it in their list and at the top of the conversation, anyone in the group can change it, and Remove picture brings back the members' colours.
- **A sent invite stays sent.** In a group's member list, someone you've already invited now shows as invited with no checkbox — an invite can't be taken back, so the box no longer suggests it can.
- **Files show what they are.** A file Photon can't preview (a password database, an archive, a program) now shows a small icon for its kind before its name, so it reads as a file at a glance.
- **Save beam video, if you want it.** A new checkbox in Settings → Beam keeps a beam's video with its recording — every camera that was in it — and the recording's replay screen then plays the video in each person's tile; it is off unless you turn it on.
- **Recordings replay on their own screen.** Play on a wave's recording now opens a screen with everyone who was in it — each face lights up with their own voice as it plays, a scrub bar and Play/Pause sit underneath, and tapping someone mutes just them; it works the same for two people or a whole group, and a group's recording can be exported too.
- **One page for each person.** Tapping someone in People, the button at the top of your conversation with them, or their name in a group's member list now opens the same page — who they are, their devices online, verification, Message, Boot, and clearing your conversation with them — and Back returns to where you came from.

## v137
- **Smoother beams on a busy connection.** When a wave's audio noticed the connection backing up, the video could still read that moment as calm and raise its quality straight into the jam; it now steps down with the audio, and on a home network the picture tops out at 1920 wide instead of the camera's full size, which phones could not decode smoothly.
- **Groups whose members fell out of step heal themselves.** A group could end up with two versions of its keys after a join, and the two halves then silently dropped each other's photons; every device now agrees on which version wins, and the group hands everyone a fresh one so it comes back together.
- **The backup launcher copy on Linux survives.** Photon keeps a second copy of itself so it still starts if the first is damaged; on Linux that copy was being cleared out at every launch, and it now lives in its own folder where it stays.
- **Updates retry a mismatched download once.** An update downloaded while a new build was being published could fail its integrity check ("the hash didn't match"); Photon now re-reads the update list and downloads once more, and still refuses anything that fails twice.
- **Joining a big group wave starts you muted.** The first two people in a group wave or beam come in with their microphones on; from the third person on, you join muted and tap Unmute when you want to speak.
- **Files in groups reach everyone.** A device fetching a group's file from a friend could wait forever on that friend's phone while it was off, because the friend's other devices made the person look online; it now sees that one device is off, moves on, and finds the file on another device — often one of your own.
- **Back works while a picture is still downloading.** On the image screen, the Back button did nothing until the full-size copy had arrived; it now works straight away.
- **Any tap brings the picture's controls back.** With the controls hidden, tapping beside the picture now brings them back too, not only a tap on the picture itself.
- **Waves count as calls on Android.** While you are in a wave or beam, other apps' notifications and rings now play as the soft in-call tone instead of at full volume, the way they do during a phone call; Settings → Wave → "Treat waves as phone calls" turns this off if you would rather have the slightly lower audio delay.
- **Smoother waves right after Photon starts.** Photon no longer fetches files from your other devices and friends while a wave or beam is live — those transfers were crowding out the wave's audio and video on the phone — and picks up where it left off once you leave.
- **Video from phones whose encoder stalls really recovers now.** The fix for stalling video encoders restarted them on the same setting that stalled, so the picture froze every few seconds; it now switches the setting off as intended.
- **The screen stays on in a wave or beam.** The screen used to go dark at the phone's normal timeout in the middle of a beam; it now stays on until you leave, and still turns off when you hold the phone to your ear.
- **Quiet chimes during a wave.** A photon or a second wave arriving while you are in a wave or beam no longer chimes or rings at full volume from the loudspeaker; it plays once, softly, wherever the wave is playing (the earpiece or your headset).
- **Every address a device has is published.** Each device now tells the phonebook every address it can be reached at — all its IPv6 addresses, its Wi-Fi and Ethernet addresses, a VPN — so friends' devices can find it on whichever one works.
- **Devices with several addresses connect.** Photon now remembers every address each of a friend's devices answers at — several IPv6 addresses, Wi-Fi and Ethernet, a VPN — instead of only the last one, and learns each device's own LAN address even when one person has several devices on the same network, so group waves between devices in the same house find each other.
- **One person, one stream.** Joining a group wave or beam from a second device now moves you there: your first device leaves, everyone else switches to the new one, and you never show up twice or echo yourself; tap Join on the first device to move back.
- **Smoother video from phones whose encoder stalls.** Some phones' video encoders choke on their low-latency setting, and Photon used to answer by shrinking the picture to a postage stamp; it now turns that setting off first and keeps the size.
- **Leave, not End.** The red button in a wave or beam now says Leave: nobody ends a wave for everyone — each person leaves, and it is over when the last one does.
- **Photons that arrive out of order still notify.** A photon that reached a phone ahead of an earlier one it follows was filled in quietly as old history, so it never chimed; it now notifies like any new photon.
- **Mute and camera off without leaving.** A live wave or beam — two people or a group — has a Mute button that silences your microphone until you tap Unmute, and the camera button now reads Camera off while your video is going out; the wave carries on either way.
- **No crash when a beam ends on a phone.** Ending a beam could crash Photon on Android if the camera delivered a frame at the moment it was being closed.
- **Photon keeps running in the background on Android 15.** Android 15 stops some background services after six hours a day, which made Photon close itself; it now runs as a messaging service, which Android does not cut off.
- **Wave and Beam buttons work in groups.** In a group conversation the buttons showed as ready but ignored every tap; they now start or join the group's wave, and read "no direct path" when nobody in the group can be reached directly.
- **Join a group wave at any time.** A wave or beam already running in a group can be joined late — the Wave and Beam buttons say "Join" — and anyone can leave and come back while it goes on.

## v136
- **Conversations no longer go silent after a device reset.** When one of your devices came back from a reset with old keys for a friend, it could start a new key exchange that the friend never finished, and your other devices then followed it — after which nothing either of you sent arrived; your devices now take the keys from each other first, and only ever follow keys the friend is actually using.
- **Group waves past eight people.** A group wave used to stop at eight devices; it now takes as many as join.
- **Lighter group waves.** In a group wave your device now encodes your voice once for everyone instead of once per person, and when someone joins, the others answer only them instead of the whole group, so a large wave no longer floods every device.

## v135
- **A cleaner wave and beam screen.** The screen is now three bands — the people or the picture, a strip with the name and status, and the buttons — so nothing covers anything else; the microphone and speaker buttons sit in one row and respond to every tap.
- **Pictures with rounded corners.** Video in a beam, your own preview and each person in a group beam now take the same rounded shape as Photon's window and buttons.
- **See yourself before they answer.** When you start a beam, your camera shows straight away while it rings, and the other person sees you the moment they answer.
- **More cameras work, and the right one is picked.** Cameras that only send Motion-JPEG now work on Linux, and a real camera is chosen ahead of virtual ones from OBS or similar programs.
- **Turn your camera.** Settings → Beam can turn the picture from each camera by a quarter, half or three-quarter turn, for a camera mounted sideways or upside down; it is kept per camera on that device.
- **Microphone and speaker choices never get stuck.** The buttons always cycle back to Auto, and a chosen microphone or speaker that won't work switches to the system default for that wave instead of leaving you unheard or hearing nothing.
- **The numbers behind a wave.** The wave screen now shows which microphone and speaker are in use and, on a beam, what your camera delivers, what is being sent and what is arriving.
- **Permissions come first.** Starting or answering a wave now asks for the microphone, and a beam for the camera too, before anything is sent; if one is switched off, Photon says which and opens the settings page where you can turn it on, instead of starting a call nobody can hear or see.
- **Answer in kind, at a glance.** An incoming ring now leads with a large button for what is coming — Beam back for a beam, Wave back for a wave — with Reject and Decline smaller beside it; if your camera is off or missing, an incoming beam is answered with Wave back.
- **A beam rings three times.** A beam's ring has three quicker bursts in the same time a wave's ring has two, so you can tell them apart without looking.
- **Quieter alerts on computers.** Message chirps, group chimes and the ring now play at an eighth of their old loudness on Linux, Mac and Windows.
- **One device answers, every device stops ringing.** When you answered on one device, another of yours could start ringing again a moment later for the same call and keep going for twenty seconds; it now stays quiet.
- **Phone video no longer freezes at high quality.** Some phones' video encoders stall at their largest size, which froze your picture on the other end until you switched cameras; Photon now keeps to the sizes the phone's encoder can sustain and recovers by itself if it stalls.
- **Try your camera and microphone in Settings.** Settings → Beam shows a live preview of your camera, with its turn applied, and lets you switch cameras; Settings → Wave has a microphone test with a live level and waveform, and buttons to pick the microphone and speaker.

## v134
- **Sending a big attachment no longer chokes your connection.** Photon used to fire large files at the other device as fast as it could, which filled your upload link and could make everything else fail meanwhile; it now watches how long its packets take to come back, slows down the moment a queue starts building, and leaves room for everything else.
- **No more white dots in a focused text box.** A focused text box could show a fine grid of white dots, one every few pixels; the highlight is now worked out at full colour depth and lands exactly on the theme colour.
- **Clicking off a text box lets go of it.** Clicking anywhere outside a text box, or moving the window, now takes the typing focus away and then does whatever the click means there: selecting a photon, opening something, dragging. The compose box's own buttons (Send, link, attach) keep it focused, so you can keep typing.
- **Waves start at the right loudness.** Photon measures each microphone's speaking level during a wave and starts the next wave from it, but it was ignoring that measurement whenever it hadn't also measured the speaker's echo, so many devices began every wave with a large boost. On a Mac, Apple's voice processing now always counts as the microphone's processing, so Mac waves start without any extra boost.
- **Waves from one of your devices no longer fail to connect because another of your devices helped.** When you placed a wave, your other devices could pass the invitation along on their own connection, and if that copy reached your friend first, the two sides ended up with different keys for the call: it showed as connected but stayed silent, "reconnecting" on both ends. Your other devices no longer pass waves along, and a ringing device now always uses the key the caller itself sent.
- **A loud microphone no longer comes through crushed.** Photon gives a microphone it hasn't measured yet a boost of up to eight times, and only re-measured once it heard clear speech. A microphone that was already loud never sounded like speech to it, so it stayed boosted into the limiter for the whole wave. Now any microphone that would come through too loud has its boost taken away within the first second.
- **Waves you place from a Linux or Windows computer sound right.** Placing a wave from a desktop could leave two microphone streams running once the other person answered, because the ringing sound's audio hadn't finished closing when the wave's opened. The wave sent twice as many frames as it should and sounded broken on both ends. The ringing now fully lets go of the microphone and speaker before the wave takes them.
- **All means all, and People means people.** The All filter on the main screen now lists everyone you've added, including people you haven't talked with yet, beside your atoms, molecules and invitations. People lists only people, and tapping one opens their page (what they share, their devices, Boot) with a Message button that opens the conversation of the two of you.
- **Adding a friend finishes even when your devices split the work.** When you and a friend added each other, the secure handshake could wait forever if their "I added you" reached a different one of your devices than the one running the handshake, or arrived while their app was restarting. Your devices now pass that news to each other, Photon says it again each time the friend comes back online, and a friend whose list of your devices never arrived fetches it from fgtw.org.
- **No black corners on desktops without a compositor.** On Linux desktops that run without compositing, Photon covered the whole screen in black (fixed with a patch from Josh Cogliati); the window's rounded corners now show the desktop behind them too, with a hard edge where the compositor would soften it.
- **Everyone's ideas are public, and you can follow them.** Settings → Ideas now lists every idea and fix anyone has sent, with what became of each. As you type yours, the ones that share your words show up right under the box, so you can see whether it's already in before you send it. Each one says plainly where it stands: received, planned, in the works, done (and in which version), not planned, or already asked. A new switch there, off unless you turn it on, gives you a notification whenever someone sends a new one.
- **Your voice sounds clean from a Mac.** On a Mac's built-in microphone and speakers, Apple's own voice processing already evens out your level, and Photon was boosting it again on top, so the other person could hear you distorted; Photon now leaves that processed sound alone, while headsets on Bluetooth or the headphone jack keep Photon's own handling.
- **New default pictures for people without a photo.** Anyone who hasn't set a profile picture now gets their own pastel spiral pattern, made from their public identity, so it looks the same on every device and tells people apart at a glance.
- **Smoother colours everywhere.** Photon now draws in 16 bits per colour on every platform, so glows, shadows and gradients are finer and free of banding.
- **On Linux, the launcher is simply `photon`.** The command that starts Photon and falls back to the last good version if an update won't start is now called `photon`; the old `photon-launch` is removed when you update.
- **Building Photon yourself is one command.** If you build from source, `./build.sh` now fetches every project Photon needs, builds it and starts it.

## v133
- **Tap a picture to hide its controls.** In the picture viewer, a tap on the picture hides the side panel, the info and the Back and Save buttons, and another tap brings them back. With the controls showing the picture stays put and zooming resizes the controls; with the picture alone, zooming, scrolling and dragging move the picture.
- **No more black box behind pictures.** The picture viewer no longer covers Photon's background with a big black rectangle; the picture and its controls sit on the usual background.
- **Read on one device, read on all.** Reading a conversation on one of your devices left it marked unread on the others, so replying from your phone could make your computer show that conversation as unread. Opening a conversation or replying in it now clears it everywhere, and a photon that arrives while you are reading on another device no longer marks it unread here.
- **Changing your screen resolution no longer blacks out Photon.** After a resolution change, Photon's window could turn into a black rectangle that covered everything and would not close; it now redraws at the new size.
- **Adding a device on your home network is more dependable.** Your device notices a new device asking to join even when the Add device screen is not open, and tells you so; and on Wi-Fi that does not pass discovery messages between devices, your device answers the newcomer directly so the request gets through.
- **Pictures stop getting stuck on "fetching".** A picture could wait forever on one of your devices if its "I don't have it" reply was lost; that reply now also travels by the relay, and a device that keeps answering but never replies about the file is passed over for the next one.
- **A cleaner picture preview.** While a picture is still arriving, its Back and Save buttons no longer sit under the conversation header, the Beam and Wave buttons stay out of the viewer, the preview fits between the buttons and the caption, and a long file name shrinks to fit instead of running off the edge.
- **The picture viewer reads at every zoom.** Its side panel now sizes to what it holds, button labels fit their buttons, and nothing runs off the bottom when you zoom Photon in or the window is small; zoomed out, the controls shrink with everything else.
- **Selected text in the chat box is replaced as you type.** Dragging or double-clicking to select text in the compose box and then typing, or pressing Backspace or Delete, now replaces the selection; before, the selection was quietly dropped when you let go of the mouse. Typing in any box also clears a selection left in another box.
- **Type your new name twice.** When you create a new identity, the box clears after the warning and you type the name a second time; if the two don't match you're told so and your first entry comes back to fix. Signing in with a name you already have still takes it once, and the name is never hidden as you type.
- **Beams back off on a choked connection.** When a connection filled up and stayed full, or went silent for a moment, beams could keep sending at full size and fall seconds behind; they now step down as soon as the delay stays high or the connection goes quiet.
- **Pick people while you create.** Tap New atom and the list becomes a picker: you are at the top, already checked, and a tap checks any friend. Your picture turns into a Create atom button, or Create molecule once you have picked someone, and everyone you picked is invited the moment it is created.
- **Atom names are kept exactly as typed.** A name can be anything, even a space or a line break, and an empty box no longer creates a nameless atom.
- **Your conversation with yourself is an atom like any other.** If you have sent yourself photons, that conversation now shows under Atoms every time, titled with your preferred name (or "Self" if you have not set one), and you can rename it, add people to it or leave it the same way; every photon in it stays. Typing your own handle in the add box now just says "That's you".

## v132
- **Adding a device no longer needs fgtw.org.** A new device on the same network hands its request straight to your other device, and that device hands back the fleet's device list and the key; fgtw.org is told afterwards when it can be reached. Friends learn about your new device from your devices rather than from fgtw.org too.
- **You are no longer in your own People list.** Your notes are now a conversation like any other and live under Atoms; type your own handle to open them, and your other devices keep them in step as before.
- **One way to send, at any size.** Photons to one friend, to a molecule, or to yourself now go out, retry, and count as delivered the same way, so fixes reach every conversation at once.
- **Pictures open in molecules.** Tapping a picture in a molecule (or in your notes) opens it in the viewer; before, the viewer stayed empty.
- **Missed molecule photons alert once.** When all your devices were offline, a molecule's missed photons now give one summary alert when they catch up, as a friend's do; a muted molecule stays quiet.
- **Opening a molecule wakes everyone in it.** Opening a molecule checks right away whether each friend in it is there, as opening one friend does.
- **Molecules stop saying "catching up" forever.** A photon sent just before a new member got the molecule's keys could leave that member's header stuck on "catching up" even though every photon arrived; it now clears on its own, and the sender holds such a photon until the new member can read it.

## v131
- **Molecule members you have never met.** If you bind a friend into a molecule and they bind someone you do not know, your photons, waves and beams with that person now work like anyone else's; before, their photons never showed for you.
- **Files from molecule members you have never met.** A picture or file sent by someone in a molecule you are not friends with now arrives from their devices directly; before, it only reached you once a friend in common had it.
- **Friends stop looking offline while they answer you.** A friend whose phone was receiving your photons could still show as offline until a separate check got through; every photon their device acknowledges now counts as them being there.
- **Group rings arrive right away.** Waving a molecule rings everyone as quickly as waving one friend does, and joining or leaving reaches the others at once.
- **Beam settings.** A new Beam page in Settings sets the largest size, the frame rate, the quality, the most data a beam may use, and whether a busy connection keeps your picture smooth or sharp. Each device keeps its own settings unless you choose to have it follow your other devices.
- **HDR beams.** On a phone whose camera can capture HDR, turn on HDR on the Beam page and highlights brighter than white reach the people you beam, shown in HDR on screens that can show it. Cameras that only capture standard range, such as most laptop webcams, show the switch greyed out.
- **Test patterns for your screen.** The Beam page shows gradients and patches that compare white with the brightest your screen allows, and show any banding.
- **Drag files out.** On a computer, drag a picture or file from a conversation straight onto your desktop or into a folder, and it lands there.
- **Saving on a Mac works.** Save now opens the Mac's own save window, starting in Downloads, so you can put the file wherever you like; before, macOS could quietly block the save.

## v130
- **Waves and beams in molecules.** Tap Wave or Beam in a molecule and every member's devices ring; whoever joins hears everyone else who has joined, and anyone can leave while the others carry on. The wave screen shows everyone in the wave, each lit by their own voice, and with cameras on it shows every picture side by side. Group waves are recorded like any other wave, each person on their own track.
- **Waves that cannot be knocked off.** A single forged packet aimed at a live wave could stop it from hearing anything more; a wave now ignores anything that is not genuinely part of it.

## v129
- **Molecule photons reach all your devices.** If you use Photon on more than one device, a photon in a molecule could land on one of them and never show on the other; your devices now hand each other every photon they hold.
- **The first photon after someone joins arrives right away.** When a molecule's keys changed, because someone joined or left, each person's next photon was turned away by everyone else and only arrived when it was sent again; it now arrives the first time, in molecules and in chats with one friend alike.
- **Photons that arrive early are kept.** A molecule photon that reaches your device a moment before it is ready to open it, such as just after you join, is held until it can be opened instead of being lost.
- **Less churn while a friend is offline.** A photon waiting for a friend who is offline is no longer re-sent every couple of minutes, which was wasting battery and data on your devices.

## v128
- **Lighter on memory.** Photon no longer builds a large lookup table the first time it handles text, which saves tens of megabytes on every device.
- **Harder to fool with a bad clock.** A handful of checks that compare times from other devices, such as how fresh an invitation or a bind request is, could be thrown off by an extreme timestamp; they now judge every timestamp correctly.
- **Smoother glow.** The glow around text boxes fades into its brightest point instead of stopping at a hard limit.
- **A big tidy-up underneath.** Hundreds of defensive checks across Photon and its libraries were proven unnecessary and removed, and the ones kept now say why they are there; nothing else should look different, but it is all a little faster and easier to keep correct.

## v127
- **See who has each photon.** Every photon you send shows a small ring beside it, one segment per person in the conversation in their colour, filling in as each of them receives it. Your own segment fills once it has left your device. Tap a photon to see each person by name: has it, or waiting.
- **Beams and waves from a Mac have sound again.** Answering a beam or wave right as it started ringing could leave a Mac with no sound either way for the whole wave, though video still worked.
- **The notification switches work.** Turning off the chime or the vibration for new messages, or the vibration for incoming waves, now actually silences them; the switches also show what you last chose.
- **Tapping a notification opens its conversation.** On Android, and on Linux desktops, tapping a message notification takes you straight to that conversation or molecule.
- **Molecule photons hop between members.** If someone sends to a molecule and goes offline, any member who received it hands it on to members who come online later, so it reaches everyone even if the sender is never online at the same time as them.
- **Invitations reach all your devices.** An invitation to a molecule now shows on every one of your devices, not only the one it happened to reach first; it rings once.
- **Leaving a molecule reaches all your devices.** Your other devices leave too, including ones that were off when you left and molecules you were alone in.
- **Fewer photons lost when someone has just joined.** A photon from a new member that arrives before your device knows they joined is held until it does, instead of being dropped.
- **Smooth window dragging on Linux Wayland desktops.** Dragging Photon’s window no longer jitters, and Photon no longer catches clicks across the whole screen there; it now runs through XWayland when that is available, the same way it runs on X11.

## v126
- **Update your friends too.** This version changes how Photon keeps each friendship's keys, so a chat with someone still on an older version can pause until they update; every device updates itself, so it sorts itself out within the day.
- **Every conversation works the same, whatever its size.** Just you, you and one friend, or a whole group: the same panel opens from the orb, with the people in it (Bonds), the conversation in numbers, and Manage. Tap anyone in Bonds to see their page.
- **People and conversations are separate.** Adding a friend no longer starts a chat by itself. Everyone you've added is under People; tap one to message them, and your conversation with them starts right there.
- **Invitations have their own row.** An invitation to a molecule sits at the top of your list with Bind and Decline, instead of a card inside your chat with whoever sent it. Decline undoes it on their side too, as if it was never sent.
- **Molecules can do everything a chat can.** React, edit, reply, resend, delete for everyone, star, send and open pictures and files, and clear history all work in molecules now, and their files copy to all your devices.
- **Start as many atoms as you like, named or not.** An atom without a title shows the names of the people in it, and any number of atoms or molecules can share a title.
- **One colour per friend.** A friend wears the same colour on your devices in every conversation they're in.
- **A molecule shows where it stands.** While you're joining or catching up, the line under its name says so, the same way a new friendship shows its progress.
- **Keys stop getting stuck.** Each friendship now has its own secure channel, and when two devices disagree about a conversation's keys the one that should fix it does, right away, instead of each side waiting for the other.
- **Invitations ding.** An invitation to a molecule rings and shows a notification, the same as a message from that friend.
- **Bind once for all your devices.** Binding on one device brings the molecule to every device you own, and the invitation shows as answered everywhere.
- **No more missing messages in molecules.** When someone joined, the new keys could go out locked with themselves and leave members unable to read anything after; they now go out readable, and a member who falls behind is handed the current keys by the next person who hears from them.
- **Leaving a molecule leaves on all your devices.** Your leave now reaches the other members and your other devices, instead of staying on the one you tapped it on.
- **One device answers for you.** When someone joins a molecule you started, one of your devices answers instead of all of them at once, so everyone ends up on the same keys and every message reaches everyone.
- **Two people joining at once stay in one molecule.** When a second person joined before the first one’s keys had settled, the molecule split in two and each half couldn’t read the other; now everyone who joins in that window gets the same keys.
- **Everyone who joins a molecule receives its photons.** People who joined, rather than started, a molecule were silently missing what others sent to it; they now get everything, and a new member learns about everyone who joined before them.
- **Invitations appear right away.** A new invitation shows on your list the moment it arrives, without needing a tap.
- **Phones send while in the background.** A phone with Photon in the background received photons but held some of its own outgoing ones (and key updates for molecules) until the screen came back on; it now sends them straight away.
- **Joining works when a friend has invited you before.** A new invitation from someone whose earlier molecule you left now joins properly.
- **Files send in molecules.** Dropping or picking a file in a molecule sends it to everyone in it.
- **Buttons answer right after a page change.** A button under the pointer lights up and works straight away, without moving the mouse first.
- **Panel and settings buttons never go dead.** A button in a conversation’s panel or in Settings could stop lighting up and stop answering clicks after a small part of the screen redrew, such as a blinking text cursor; they now always respond.
- **Phone logs stay small.** A damaged spot in the diagnostics log stopped it from ever trimming, so it grew without limit; it now skips the damage and trims as it should.
- **Safer molecules.** A molecule's member list now only accepts changes signed by the member's own devices, a member can only delete their own messages, and new keys for a conversation are only accepted from someone in it.

## v125
- **Molecules reach all your devices.** A molecule you start now shows up on your other phones and computers straight away, so any of them can let a friend in. Before, it stayed on the device that made it until someone posted in it, so a friend's join could wait on a device that was asleep.
- **A molecule you've joined shows up right away.** It appears in your contacts list, marked as joining, the moment you tap Join, instead of only once your friend's device answers.
- **Friends on a phone network stay direct.** A friend whose direct connection worked could still flip back to the relay every minute or so, because their replies only ever came back through it; the working direct connection now keeps them green.
- **Mac: clicks land the first time.** With Photon in front, a click could fall through to the window behind until you dragged the mouse; Photon now notices the pointer coming back over it.
- **One corner shape everywhere.** Buttons, checkboxes, dropdowns and text boxes now share the window's own corner curve, so every surface has the same smooth edge.

## v124
- **Linux: Photon survives screen changes.** After plugging in or unplugging a monitor, or changing the resolution, Photon could paint the whole screen black or not show up when clicked until you closed and reopened it. It now picks up the new screen layout right away.

## v123
- **Phones stay signed in when Android restarts itself.** Android sometimes restarts its own framework in the background, for example to finish a system update, without restarting the phone; Photon took that for a reboot and asked for your handle again. It now asks only after a real restart, and updating to this version keeps you signed in.
- **A new device no longer rings for old photons.** While a new phone or computer catches up on a conversation, a friend's devices send it the older photons it's missing, and each one used to ring as if it had just arrived. Those now arrive quietly; a photon that was genuinely held up still rings.
- **Safer, faster storage.** Photon's storage engine had two rare bugs that could lose a just-saved item when storage was nearly full and being tidied at the same moment; both are fixed. Tidying now happens while Photon is idle instead of in the middle of a save, and incoming file pieces are saved in batches, so a phone taking in lots of files no longer stalls for seconds.
- **Files arrive intact and without waiting around.** When two of a friend's devices sent at the same time, their pieces could get mixed into one broken file that was then asked for again and again; each transfer now belongs to the device that started it. A device asked for a file it doesn't have now says so, and Photon asks the next device at once instead of waiting 20 seconds; a device that can't be reached ends the wait the same way, and one that is sending is never abandoned for another.
- **One dead address no longer holds everything up.** An address that never answers, often a phone's expired temporary address, is set aside until it's heard from again instead of making everything queued behind it wait.
- **Computers sit quietly when idle.** A leftover schedule kept Photon waking about sixty times a second on desktops with nothing to do, and the age under a selected photon redrew every second even with the window hidden. Photon now sleeps until something actually happens.
- **Keeps space free for you.** Each device keeps an eighth of its disk free. When it runs short, it stops downloading wave recordings and lets go of its oldest unstarred ones, but only those another of your devices confirms it still has; the entry stays in the conversation and can be fetched again.
- **Smoother beams.** Turning your camera on or off no longer freezes Photon, the camera permission prompt appears when you press Beam instead of halfway into a wave, hanging up no longer pauses, and the end button says End beam while video is on. Some phones were sending their own video at a frame or two a second; Photon now hands each frame back to the encoder before sending it.
- **Less knocking on doors nobody answers.** Photon no longer keeps sending history to your own devices that are switched off or were never finished setting up, pinging a device you locked out, or treating a blank entry in your device list as a device. Your devices catch up when they come back.
- **The relay only when needed.** History and files go through the relay only when there's no proven direct path to you, or after a direct answer went missing.
- **History catch-up stops tripping over itself.** Every page of history used to be thrown away when its second copy arrived, a leftover blank copy of a file photon bounced back and forth on every check, and big file transfers queued in front of history. All three are fixed.
- **A friend's lost device stays blocked, steadily.** A device a friend reported stolen was being blocked and unblocked over and over; only their device's sealed answer can change that now.
- **A friend no longer flashes offline** when you open their conversation over a slow relayed connection.
- **Transfers recover from a lost last word.** A sender no longer waits forever when the receiver's final "got it" goes missing.
- **Mac: reopening Photon from the Dock** now counts as the window being back, so the open conversation doesn't ding and the screen updates.
- **Clearer logs for alerts and permissions.** Logs now say whether a notification was shown or held back on computers, and on phones whether notifications are allowed and whether battery saving may delay them.

## v122
- **Photon draws in HDR on phones that can show it.** On an HDR phone such as a Pixel 8 Pro, highlights brighter than white, like the bright parts of an HDR photo, can now really glow, while the rest of Photon looks exactly as before. Photon asks the screen for extra brightness only while something on screen is brighter than white, and only as much as it needs, so an ordinary screen of messages never boosts the display. It needs the phone's own HDR brightness setting (Settings → Display) switched on, and battery saver off.
- **HDR pictures keep their highlights.** An HDR photo you send or receive now keeps the light above white in its preview instead of flattening it, and profile pictures can carry HDR too.
- **Colours are defined with room above white.** Every colour in Photon is now described in a way that leaves headroom for HDR; on an ordinary screen they look the same as before. On Macs, profile pictures and previews were being colour-converted twice, which shifted their colours slightly; that's fixed.
- **Devices can find each other again.** For about a month, Photon's address book quietly rejected every device's address because of a signature check that was too strict, so devices had to find each other by slower routes. Addresses verify again, so direct connections come up sooner and more often.
- **A friend's new phone or computer is recognised right away.** When a friend adds a device, Photon now refreshes its list of their devices the first time that new device answers, instead of ignoring it for hours. On a friend's brand-new device, this was what left a conversation stuck on "testing the secure channel" even though messages were getting through.
- **History catches up on slow connections.** Older messages that arrive after Photon has already asked again are now kept instead of thrown away, so a new device fills in its history sooner.
- **A friend on your own network stays green.** A friend's device on the same Wi-Fi no longer turns to the amber "relay only" ring right after you connect, just because a backup copy of a message came through the relay.
- **Removing a device warns you first.** Arming Release on a device now checks your other devices and tells you if any files or wave recordings exist only on this one, with their size, and which of your devices haven't answered yet. **Copy, then release** has another of your devices fetch them first; this device then asks to be released by itself once everything has a second home, even across a restart. Stop waiting cancels it.
- **Files carry their own fingerprint.** A file you send now travels and is stored inside a small wrapper that names it by its own contents, so any device can check a copy by itself. Devices on older versions still receive files as before.
- **Profile pictures are signed by their owner.** A profile picture is now accepted only when one of that person's own devices signed it, and an older picture can't be replayed over a newer one; your own picture also follows you between your devices. Friends on older versions keep seeing your previous picture until they update.
- **A smaller Android download.** The Android app is about 75 MB instead of 250 MB: debugging information that should have been removed was being shipped inside it since mid-September.

## v121
- **Pick your camera, microphone and speaker during a wave.** Tap your own picture during a beam to switch to the next camera on any phone or computer; its name shows underneath. The microphone and speaker buttons show which device is in use, and each tap moves to the next one, starting with Auto. Your choice is remembered on that device.
- **Waves work on computers without a default sound device.** If the system names no default microphone or speaker, Photon now uses the first one it finds instead of going silent.
- **Adding a device works again.** A new phone or computer can join your other devices again: the request is no longer turned away as too large, and tapping the green "finish" on your existing device now completes the join instead of doing nothing.
- **Links look clickable.** The pointer turns into a hand over a link in a message.
- **The pointer changes shape on a Mac even when Photon isn't the front window.** Hovering a link or the message box shows the hand or the text cursor without clicking Photon first.
- **Plugging in or unplugging a monitor no longer crashes Photon.** When the screen briefly shrank to almost nothing, a picture too small to draw could stop the whole app; now it's simply skipped until the screen comes back.

## v120
- **Waves and beams no longer give up.** A wave or beam that loses its connection now starts reconnecting after 2 seconds instead of 5, and keeps trying for as long as it takes rather than dropping after 30 seconds, so an unattended beam stays up through a network outage and picks up again when the connection returns. It ends only when someone hangs up.
- **Direct connections, fixed in three places.** Devices now share the real port they listen on at home, so two devices on the same network can reach each other directly instead of trying a port that only works from outside. When two of a friend's devices sit behind the same router, Photon no longer mixes up which address belongs to which. And while there's no direct path to a friend, messages go straight over the relay instead of first retrying a dead address for minutes. Devices on this version can't read the new address details from older versions, so update all your devices.
- **Your unsent messages follow you.** A message you've started typing is now shared across your own devices whenever it's saved, so you can start on your phone and finish on your computer. Whichever device edited it last wins, and if a newer version arrives while that conversation is open, it replaces what's in the box.
- **Turning the screen off now saves what you're typing.** On phones, the screen going off, switching apps or pulling down the shade now counts the same as switching away from the window on a computer: your unsent message is saved, the cursor stops blinking, and your other devices know you've stepped away. On Macs the display going to sleep does the same.

## v119
- **Text at its true weights.** Photon's fonts are now variable, so every weight the app asks for is drawn exactly instead of snapping to the nearest of a few fixed ones, the dozenal digits included. Small text is drawn a touch heavier and large text a touch lighter so every size reads the same.
- **Fixed: a wave answered in the same moment its keys were refreshed never connected.** The answer now also goes out under the keys the caller may still be holding, and if the answering side never hears the caller, it sends the answer again every couple of seconds until the wave connects.
- **Fixed: turning a beam off and on again mid-wave froze the other side's picture.** The beam now carries on where it left off instead of starting a new stream the other side can't read.
- **Fixed: a Mac answering with Beam back never sent its camera** when macOS hadn't been asked for the camera yet. Photon now asks, and the camera goes out once you allow it.

## v118
- **Fixed: Macs that never asked for the microphone.** A Mac installed before the microphone description existed kept an old app description that updates never replaced, so macOS refused the microphone without asking and Photon wasn't even listed in Settings. Photon now repairs its own app description on launch; if macOS refused without asking, quit and reopen Photon once and it will ask. The wave screen's microphone messages now wrap onto several lines, and a beam you start says "beaming", not "waving".
- **Switch cameras mid-beam.** Tap your own picture during a beam to move to the next camera: the front camera, then each back lens from widest to longest, including the zoomed modes. The beam carries on without dropping, and each lens sends its own colour.
- **Beams use the camera's own shape.** A phone beam now sends the whole picture the camera sees, at up to about 5 megapixels and 30 frames a second, instead of cutting it to widescreen. Lower quality steps are exact halves of it.
- **Development builds move onto a newer release by themselves.** With "Install updates automatically" on, a development build now installs a newer release when one comes out, the same way a release build does. A newer development build is still never installed automatically: those stay a choice on the Updates page.
- **Fixed: beam colours were tinted green.** Photon was reading its colour conversion tables in the wrong order, so a camera that Photon trusts to send ordinary sRGB, including Macs and many Samsungs, arrived with a green cast. Whites are white now.
- **Calibrate a phone's camera for beams.** On phones whose camera Photon can take raw colour from, a Calibrate button sits beside a running beam. Hold a VERICHROME target up to the camera and tap it, and the beam switches to a calibration measured from your own camera under your own light. The first scan of a target downloads that target's data from VERICHROME; scans after that work offline.
- **Beams are picture and buttons.** Once a beam's picture is up, the wave screen drops the avatars, the ripples and the name; only a warning (such as a microphone problem) still shows over the picture.
- **Fixed: missed parts of a beam showed as flat green.** A beam now sweeps in over Photon's own background: any part of the picture that hasn't arrived yet is see-through, so the picture fills in stripe by stripe as it starts, with no green and no black.
- **Fixed: beams from some phones looked very green.** On phones that can't hand Photon their camera's raw colour completely, such as many Samsungs, Photon now leaves the phone's whole colour pipeline in charge (white balance, colour and tone curve) instead of sending half-processed green pictures. Samsung switched its white balance off whenever Photon supplied its own tone curve.
- **Beams adapt to your connection.** A beam now runs from a postage stamp to full 1440p, stepping down at the first sign of a struggling link and back up once it's been clean for a few seconds. Most steps only soften or sharpen the picture, which costs nothing and causes no hiccup; changing the picture's size is reserved for big moves, and the ladder holds the lower setting when a connection hovers between two, so it doesn't flicker back and forth. On a metered connection, beams stay at 640×360 or below.
- **Beams arrive the right way up.** Your phone sends its camera's picture as the camera sees it, with a note of which way is up from Photon's own sense of how you're holding the phone, and the other side turns it upright. The picture fills the top of the screen, as large as fits, with the wave buttons in the space below it; your own camera shows in its corner, mirrored the way a mirror shows you.
- **Fixed: a phone could look offline for days while Photon was still running.** If Android closed Photon's screen in the background, or restarted it on its own, Photon stopped talking to anyone until you opened it again. It now keeps running without its screen, comes back by itself after Android restarts it, and a watchdog revives it if it ever stalls.

## v117
- **Beams: video in a wave.** Tap Beam on a conversation to start a wave with your camera on, or tap Beam during a wave to turn your camera on or off. The picture is encoded once on your device, carried on the wave's own encrypted path, and never passes through a server.
- **Beams work on phones, Macs and Linux computers.** Phones send with their own video hardware and show incoming beams; Macs and Intel or AMD Linux computers with a camera send and receive. Windows and ARM Linux computers can't send or show beams yet, so their Beam button stays greyed.
- **Your camera's true colour.** On a phone, the camera's automatic colour adjustments are switched off and the camera maker's own colour data travels with the picture, so a room lit by warm bulbs looks warm, as it really is.
- **See what you're sending.** While you beam, a small picture in the corner of the wave shows your own camera, in the colour the other side sees.
- **Answer in kind, or the other way.** Every incoming ring offers Wave back and Beam back, plus Decline. The big button is whatever is coming at you: a wave is waved back, and a beam is beamed back with your camera on. The smaller button above it answers the other way. When someone beams you, the ring screen says "incoming beam".
- **On a Mac, Photon now asks for the microphone and the camera.** The first wave or beam raises the system's permission prompt. If either is switched off for Photon, the wave screen says so and System Settings opens on the right page, where one switch fixes it. Before this, a Mac with no permission captured silence and nobody was told.
- **Fixed: a Mac installed from the release installer could never be asked for the microphone,** because its app description lacked the line macOS needs before it will ask.
- **A silent microphone is named.** If your microphone delivers nothing for three seconds during a wave, the wave screen says "your microphone is silent", so you know which end is broken.
- **Fixed: a slow log submission could knock your clock minutes into the future,** which put your messages out of order, made the other side ignore your wave answers, and made the wave screen show seconds of delay that weren't there. A server refusing a slow upload is no longer mistaken for a wrong clock, log uploads are given the time they take, and one loose clock reading can no longer tilt the clock.
- **Fixed: your phone stayed quiet when the mouse merely crossed Photon on your computer.** Only an actual click, tap, key press or typed text now counts as using a device; hovering and scrolling do not.

## v116
- **Fixed: files dropped onto the bridge could vanish.** On a fast network the file's pieces could arrive before the host knew a file was coming, and were thrown away. Now every piece introduces itself, so they can arrive in any order. The host asks again for anything missing, picks up where it left off after a restart, and the sending device keeps its copy until the host has every piece. A drop of a large file also no longer freezes the window while it is read.
- **Files in conversations finish sooner on fast networks.** A piece that arrives ahead of the file's outline is now kept instead of being re-requested twenty seconds later.
- The release notes on the Updates page and on the website no longer show stray asterisks around the first sentence of each note.

## v115
- **Files no longer ride inside the conversation.** A file photon is now just a pointer; its name, type and pictures travel in a small separate record that loads after the conversation is already on screen, so long conversations full of files open instantly. Until a file's details arrive, its line shows an ellipsis. Older versions of Photon still receive these files and can fetch and save them, but show them without a name or picture until they update.
- **Fixed: a file sent from one of your devices showed up on your other devices as two photons, a blank one and the file.** The blank copies already stored disappear the next time the conversation loads.
- **A finished transfer turns green.** When a file you are sending is delivered, or one you are receiving lands, its row turns green and its progress bar runs edge to edge.

## v114
- **PDFs show their first page.** A PDF in a conversation now shows page one as its picture, on every device, including PDFs sent before this update once the file is on the device. Tap the page to open it larger; Save exports the PDF itself.
- **Every file says where it is.** A file's details now say "on this device" or "not on this device", separately from whether your friend has received it.
- **All your devices keep a copy.** Each of your devices now fetches any file it is missing, one source at a time, from your other devices or your friend's. Phones only do this on Wi-Fi.
- **Fetching a file now asks all of the sender's devices.** If a friend sent you a file from their computer and their phone is the device you usually talk to, tapping Fetch used to ask only the phone, which might not have it. It now works through each of their devices in turn until one answers.
- **Scrolling is a memory move now.** On the contacts screen and in a conversation, dragging or flicking slides the pixels already on screen and draws only the strip that came into view, instead of redrawing everything every frame. Settings pages still redraw the old way for now.
- A flick on a list now glides at the speed your finger actually had in its last few frames, measured per frame so a slow frame cannot inflate it. A short pause before lifting stops the glide; the brief moment the finger leaves the glass does not.

## v113
- **Android installs its own updates.** With "Install updates automatically" on, a phone on Wi-Fi now downloads and installs a new release by itself. The very first time, Android asks you to confirm once; after that, updates land silently and Photon comes straight back, signed in. A phone in the middle of a wave or a key ceremony waits, and a phone on mobile data just shows the update and waits for your tap.
- **Fixed: a pill on the Fleet page could fire the wrong action** (the Lock-out pill). The page's buttons now share one bookkeeping number.
- **Half-typed messages survive a desktop update.** The compose box is saved before the app swaps itself for the new version.
- **Contact colours are drawn evenly.** Each contact's text colour is still a fixed half-brightness, but it is now picked evenly from everything that brightness allows, instead of being pushed out to the most saturated edge. Expect gentler, more varied colours; every contact's colour will change once.
- **Image viewer: a bar while the picture arrives.** Opening a photo that is still on your other device or a friend's showed the preview and nothing else until the original landed, which looked like a hang. The viewer now draws a bar for the fetch (how many pieces have come in) and then for the decode, and a big file is sealed to disk off the drawing thread when you send it.
- **Android: colours in the image viewer.** The viewer's picture, navigator and histogram packed pixels in desktop byte order, so red and blue traded places on Android. Fixed in opsin, which the viewer is.
- **opsin: no more frozen window.** Arrowing to the next RAW, dropping a file, pressing V to convert, and the first open all ran their decode on the window's own thread. Each now runs behind a progress bar, and the window comes up before the first file is decoded.

## v112

- A flick on a list now carries the fastest of its last five moves, so a slow finger-lift no longer kills the glide.
- A new Ideas page under Settings: send an idea or a fix to the developer anonymously, and see what became of each one you sent.
- On a development build, the Diagnostics page on Android shows the bracket-chord debug toggles as buttons, since a phone cannot hold two keys.
- Flicking a list on a phone now keeps it moving after your finger lifts, one pixel per frame slower each frame until it stops; a new touch stops it at once.
## v111

- On a Mac, waves now run through Apple's voice processing for echo cancellation by default, with its gain control off so the mic stays calibrated; untick the Wave page's box to use the plain path on headphones.
- On Android the loudspeaker now always runs through the phone's own voice processing, whose echo cancellation is far better than ours on that route; the earpiece keeps the lower-latency raw feed unless you tick the Wave page's box.
- With the phone's own voice processing switched on, the wave's level and echo controls stand down and leave it to the phone, and its measurements no longer overwrite the mic's calibration.
- The playout no longer nudges its timing every frame once it has settled; a faint time-stretch under every word is gone.
- Fixed a wave's delay climbing by half a second after switching between earpiece and speaker, and staying there.
- Switching to the speaker no longer chops the other person's voice on its own echo.
- The Wave page has an experimental switch to run the mic through the phone's own voice processing, with its echo canceller; it applies from the next wave.
- Fixed a wave's pitch wobbling on a jittery network: the playout now adjusts its timing slowly enough that you cannot hear it, and judges the network over five seconds instead of one.
- A softly spoken far voice no longer thins out on its quiet syllables.
- Fixed a quiet wave sounding muffled and underwater: the far voice is no longer thinned by its own softness, only room noise under it is; and a route with no feedback no longer takes a fixed cut.
- The other person's voice is no longer cut down while you talk on an earpiece or headset: the cut now follows how much of your speaker actually reaches your mic, which on those routes is nothing.
- Switching output mid-wave plays the connect sweep again on the new route and measures it.
- A wave opens no louder than four times its calibration until it has heard you speak.
- Fixed the person who answered a wave losing their own voice from the kept recording, and their half of the waveform going blank on the other person's card.
- Fixed waves warbling and dropping sound whenever the other person's presence pings arrived through the relay: the reply no longer holds up the socket that receives the wave's audio.
- Fixed a wave racing through the other person's voice at double speed after their clock stepped: playout now re-anchors on the step instead of walking it.
- A development build records what the speaker actually played beside what arrived, exports it as an extra channel, and logs a timing trace every hundred milliseconds of a wave.
- Transfer packets arriving on several paths at once no longer start a transfer per path, and the receive loop reports when it kept media waiting.
- Waves on a long path no longer sound underwater: the level the far voice is scaled by now follows a smoothed reading instead of each five-millisecond slice, and every change in that scale glides across the slice instead of stepping.
- Fixed a friendship being re-keyed over a lane the other device had already rotated away from: a late frame on a retired lane is dropped, not counted as a fork.
- A molecule's unreadable frame no longer triggers a re-key with whichever member sent it.
- Fixed a conversation going unreadable after a restart or a fleet sync when the previous message was a typed row: the next message's salt source now rides as exact bytes.

## v110

- The Base page is now a full lesson: the twelve digits and how their names carry their values, counting and adding in dozenal, how a doubling count works and how to multiply, divide and add with one, how fine four digits are, what "one" is on every scale, and a "let's imagine" section with speed, temperature and mass read off the same hydrogen atom.
- The base buttons and the digit table run arabic, hexadecimal, dozenal, in the order the world met them; dozenal stays the default, and the arabic page is a plain lesson on the digits 0 to 9 with no sales pitch.
- Reputation on the Base page is now a doubling count of praise over dings, so one bad review costs about one doubling whoever you are and perfect is off the top of the scale; the ladder walks two restaurants, one with twenty thousand reviews and one with four.
- Time's unit is now one oscillation of the hydrogen line, so an age reads as a doubling count from the clock's own tick: a second is a landmark on the ladder, not its unit, and a round trip reads as a time like any other.
- The Base page carries two live readings: the time of day as a share of today, ticking thirty-five times a second, and how long since you opened the page, slowing as it ages.
- A selected message shows its age live under the row, and the full date on the line below it.
- In dozenal, the point in a number is a raised dot, and a signed reading always carries an arrow: up at or above the unit, down below it.
- Tapping a message keeps it selected while you reply or play it back; a new message no longer steals the selection, and opening a conversation starts with its newest message's options up.
- Fixed the top-left orb not responding on the contacts screen until you scrolled.
- Fixed the contact list sitting under the second row of filter buttons at larger zoom until you scrolled.
- A friend whose home address changed is reached again without waiting for them to reach you first.

## v109

- On phones whose call audio path is slow, a wave now starts on the fast path (the loudspeaker, or a wired headset) instead of adding a fifth of a second of delay; the earpiece is still one tap away on the output button, marked "slower".
- Your phone remembers the output you pick for waves and the volume you set on each output, and uses them next time.
- Fixed a wave on a phone with a slow call audio path dropping almost everything the other person said.
- Waving someone, being waved and talking now share one screen: whoever is in the wave shows in the square, the main button is always in the middle of one bottom row, and placing a wave goes straight there.
- In a conversation, the orb, Beam, Wave and "‹ Contacts" tuck fully off the top as you scroll to recent messages, and drop back into place one by one as you scroll back.
- The top-left orb sits a little higher and further left.
- Waves on Bluetooth earbuds no longer go silent when the headset is still connecting at the moment of answer.
- A wave now opens with a short rising sweep and closes with a falling one, so you can hear it connect and hang up; the opening sweep also measures how much of your speaker your microphone hears, the first step toward removing echo.
- On a connection with bursts of delay, the playback delay no longer grows to cover each burst: a burst plays as a brief gap instead of adding delay to every word, which also keeps echo shorter.
## v108

- Exporting a wave now asks which format you want: WAV (plays anywhere, one channel per person) or VSF (the recording's own compressed audio, about a tenth of the size, with its start time). The file is named with the date, time and who you waved with.
- Waves on a fast connection play with less delay and fewer dropped moments: the playback buffer no longer gets thrown off by the two phones' clocks disagreeing, and the connection's round trip is measured to the microsecond.
- The wave screen's connection colour shows the same (local) colour on both phones when you're on the same network.
- Messages between two people whose key exchange went wrong halfway now recover by themselves instead of staying stuck.
- The wave screen's ripples now travel from one avatar to the other in one second and fade out as they arrive, blend smoothly, show the app's background thru them, and scale with the rest of the interface; the rings around the avatars take the colour of the newest sound, and the connection colour stays in the top-left circle.
- The window's title bar and buttons stay visible during a wave and when the contact list scrolls under them.
- On Android, saved files and exported wave recordings now land in your Downloads folder under Photon, where other apps can find them.
- Fixes messages and waves stopping between two people after v107: a stalled key exchange no longer throws away the keys a conversation already had, a phone that lost its keys starts a fresh exchange instead of refusing, and the automatic key upgrade that set this off is switched off until it can check both sides first.

## v107

- A wave no longer stays seconds behind when it starts on a slow connection: playback tunes itself continuously, one sample at a time at the quietest points of the sound, to sit just behind what the network actually needs, and a packet that takes more than twice as long as the fastest recent one is treated as lost instead of held for.
- Under each avatar, the wave screen shows the quality level that voice is sent at and how late it plays at the other end; the connection colour fills the top-left circle while you wave; the rippling picture lets the background show through quiet sound, and it stops animating when the screen is off or the window is in the background.
- The wave screen now shows the conversation as it happens: your voice and theirs ripple out of each avatar in the same colours the saved recording uses, the rings around the avatars show each side's level (green, then yellow at half, red when it clips), and the connection's colour moved to a dot beside the status line.
- A wave no longer goes rough when a phone's clock is still settling at the start: the sender used to over-correct and drift further off time for the rest of the wave; it now lines its audio up in one step and stays within a sample.
- On phones that play waves through the loudspeaker because their earpiece path is too slow, the volume buttons now control the wave's volume and the screen no longer blanks as if the phone were at your ear.
- When a wave's recording cannot be saved, the log now says exactly why.
## v106

- Booting a contact now sticks: a booted contact no longer comes back from your cloud backup, from another of your devices that had not caught up, or from a failed sync; adding them again on purpose still works.
- A contact's Manage page can now clear the conversation's waves, or its whole history, on every one of your devices at once (tap twice to confirm); recordings are deleted, and the other person keeps their own copy.
- Friendships move to a sturdier way of mixing past messages into each new key, which is what will let a deleted message's words be discarded from your devices later instead of kept hidden: once every device on both sides runs this build, each friendship re-connects once on its own (a fresh key exchange, done automatically), and your messages and contacts are untouched.

## v105

## v104

- The garbled bubbles that read like `photon-callhangup…` are gone, and so are the notifications they set off: behind-the-scenes rows (wave signals, delete requests, key updates, group invites) now carry what they are as labelled fields instead of hidden inside the message text, so they can never again show up as a message or ring you.
- This build cannot exchange messages with an older one in either direction, and attachments and kept wave recordings from before it no longer appear in your history — the old rows are cleared from the device on first launch. Update every device together.
- A new attachment's notification now says what arrived instead of showing scrambled text.
- A device that fell behind now catches up on its own: it could miss messages for hours and only recover when the app restarted, because its catch-up stopped after checking just the newest page of history.
- Catching up rings once per conversation instead of once per page of history, so a device coming back from a long sleep no longer sets off a burst of dozens of chirps.
- Saving messages is much faster on phones: a page of history is written to storage in one go rather than one message at a time, which removes the pauses when a lot arrives at once.
- Finding friends nearby over Wi-Fi Direct no longer silently fails at startup when the phone's Wi-Fi is busy: it waits for the Wi-Fi to settle and tries again.

- Each conversation keeps its own draft: what you type stays with the conversation you typed it in instead of following you into the next one, comes back when you return, and survives a restart. Drafts live on this device only.
- On the desktop you can move the window by dragging almost anywhere, not only the top bar; text boxes, sliders, the waveform and the image viewer still keep their own drags, and a plain click still clicks. How far the pointer must move before it counts as a drag follows your system's own setting.
- After updating, every friendship quietly re-connects once (a fresh key exchange, done automatically); your messages and contacts are untouched, and anything unsent goes out when it finishes.
- Photon keeps better time: its clock now learns how fast this device's clock drifts, not just how far off it is, and several time servers were being read up to a sixth of a second wrong, which is fixed.
- A wave no longer papers over lost audio: a moment that never arrived plays as a moment of silence at exactly its place, with no repeated sound, no fading and no stretching, so what you hear is what arrived. Dropouts are shorter and sharper (you may hear a tick at their edges), and a late piece of audio still plays from the point its time has reached instead of shifting everything after it.
- Waves now line up each person's voice by the moment their microphone heard it, measured against true time, so a kept recording plays both sides in step with no guessing at delay. This build cannot wave with an older one; update both devices.

## v103

- Voice is now called a **wave**, and video a **beam**, everywhere in the app: the ring panel, the notification, the stream filter, the settings and all sixteen languages. The word "call" is gone on purpose, and the About page says why in one paragraph — a call hands your voice to a company to carry, and everyone agrees to pretend nobody kept a copy, which stopped being true when data itself became the storage medium; a wave has no carrier and keeps its own recording, which is yours.
- This build cannot wave with an older one, in either direction, and wave recordings kept before it no longer open. Everything a wave is named by changed at once — the marker its signals ride under, the keys it derives, and the container its recording is written in — so both devices must be on this build or newer. Messages, attachments and everything else are untouched.
- A brand-new phone can get into your fleet again: a fresh device signs with every signature it holds, including one your fleet has not been told about yet, and the check refused the whole envelope over the one signature it had no key for — so the phone could never attest, never declare what it signs with, and never get in ("envelope: eggs do not verify at the required tier"). A signature nobody can check proves nothing, so it is now passed over instead of failing everything beside it; the fleet's own records still demand the full set.

## v102

- The Fleet page shows where your fleet stands on the new signatures: a line at the top names the strength every device has proved and how many have declared the full set, and each device's card says what it signs with — so a machine still to be updated is visible rather than guessed at, and a device you have locked out reads as locked there too.
- A device you lock out is now refused by the fleet itself as well as by the server: the lock-out is written into your fleet's own record beside the server's copy, so the locked device stops counting toward what your fleet can prove and nothing it signs is accepted, even by a device that never reaches the server.
- The Android app now signs with the full set like a desktop does, deriving its signing keys from the same source as its identity, so a phone no longer holds the whole fleet back to the weakest signature.
- A large file dropped on the bridge now arrives: the transport sends at most thirteen pieces at a time to one machine and releases the next as each lands, instead of firing every piece at once — a 345 MB drop fired 1383 pieces into a space with 26 slots, they trampled each other mid-flight and 62 landed. The same window now governs every large send (attachments, history, pairing offers), and a finished send no longer sits in memory holding two copies of itself until something else clears it.
- A file dropped on the bridge shows a progress bar on its row while it crosses: the receiving machine reports how many pieces have landed as they land, the bar fills from that on the sending side and from its own spool on the receiving side, and the "landed at …" line follows once it is whole; the receiver also stops re-reading its entire spool after every piece, which on a large drop was gigabytes of disk reads on the drawing thread.
- On the bridge, pressing Stop no longer wipes the command's output — it adds its verdict at the end, where it belongs — and a command that ends while its last output is still arriving now always gives the prompt back instead of leaving it stuck.
- The Android app's version number matches the photon inside it again: v101's wrapper said 0.100.1 while its contents were 0.101.0, because the wrapper was built from a different copy of the source than the code was.
## v101

## v100

- The Fleet page's status line and a contact's connection line now wear the path's own colour — cyan on the LAN, green across the WAN, amber over the relay — instead of a flat green for anything online, so the word and the colour agree with the device name beside them.
- Opening a conversation no longer waits on the vault: whether an attachment or a wave recording is held here is answered from memory and checked in the background, so a conversation opens at once even while a large wave is still arriving (the phone used to freeze for seconds, and once until Android killed it, while it re-checked all 545 pieces of a recording behind every incoming piece); and a crash on the Android side now writes its own stack into the log before the app dies, so the next "random close" can be read.
- A device of your own that answers is now shown online on the Fleet page from every other device: a presence verdict used to land on only the first row that knew the device, so depending on load order one of your machines could stay grey while another device of yours knew it was up (Leviathan showed the Mac offline while the Mac showed Leviathan online); the same first-row rule hid a proven direct path, so a device of yours could read "relay" here while it read "direct" from the other side; the Fleet page also logs each row's state whenever it changes.
- Your own devices stop re-running their pairing ceremony at every launch: a sibling round always ended in a proof mismatch, because one step of the exchange looked for our half of the handshake under the wrong name, sent a second answer, and then sealed with the second while the other device had already sealed with the first; each side then minted its own era for the fleet conversation and the next launch tore the round down and started again. The round now seals once, on the same secret, on both sides.
## v99

- A phone whose clock is off by more than a minute no longer gets stuck at "timestamp outside valid window": the server's refusal now says whether you are ahead or behind and carries its own clock, photon adopts that as its time base on the spot and sends again — for log submissions and for attesting alike — and the server keeps a note of every such refusal so the cause can be read later.
- Keeping a wave no longer re-encodes it: the recording is the packets the wave actually carried — your side as it was archived during the wave, the other side exactly as it arrived plus whatever was filled in afterwards, a lost moment left silent rather than guessed — so a long wave keeps in seconds instead of minutes on a phone, and a wave card with two recordings of the same wave now shows the one this device holds instead of asking to fetch it.
- The picture viewer is opsin's, whole: open any image — DNG and RAW included — and you get opsin's image area with pan and zoom, the tool panel (navigator, 1:1 and Fit, Save, Info, rotate, crop, the raw histogram with its scale and clip pills, the exposure slider, the chromaticity chart), the frame-info readout, and opsin's keys; the Back pill at the top-left, Escape, or the phone's back gesture leaves it; the old three-tier viewer with its half-stop pills is gone.
- A pigeon is now fetched from one device at a time (the friend's devices with a proven direct path first, then their other devices, then your own), instead of asking every device at once and having each of them send the whole file; a served pigeon rides the relay only when the direct path to the asker is unproven; and a pigeon already held here ignores late copies of its manifest and chunks — together the re-uploads and re-downloads that showed up as repeated transfers of the same pigeon.
- Android's glass corners are a tenth smaller, and a release build draws no hairline along the glass — the corner beyond the curve is plain black.
- A desktop or a phone on home Wi-Fi now asks its router to forward photon's port (NAT-PMP, PCP or UPnP, whichever the router speaks) and publishes the forwarded address, so friends reach it directly with no punch at all and the relay stays idle; on cellular there is no router to ask and nothing changes.
- When a friend's presence ping arrives by way of the relay, photon punches toward every address that friend has published at that instant — inside the window the friend's own punch just opened — instead of waiting for its own next presence cycle; two home routers that never lined up now get a coordinated open every ten seconds.
- A network move on a laptop that failed to re-ask the directory for its public address now says exactly which piece was missing, and the re-ask logs when it starts.
- Android's glass corners are twice as deep, so the small corners sit inside the phone's glass arc instead of on top of it.
- The Wave pill and a wave card's "wave back" now say "no direct path" and stay dim when a friend is reachable only through the relay — a wave placed there would connect and carry nothing — and flip back the moment a direct path opens.
- A friend you can only reach through the relay now gets punched at from your side too: the address lookup that turns a published address into a working direct path used to run only while a brand-new contact was still connecting, so an established friend behind a home router could stay relay-only forever from one end. And the presence ring is honest about it — green means a proven direct path; a friend reached only over the relay reads amber until the punch lands.
- Android lays out under the status bar now that it draws edge to edge: the orb, the back arrow, the wave pill and every settings header start below the bar (and the orb sits in from the corner by the same height — on desktop by the height of the window controls); the window corners keep photon's own squircle, sized so the small corners sit just inside the phone's glass arc and the big ones at twice that.
- Android draws edge to edge now — under the status bar and the gesture pill — so the window's corners are the phone's glass corners: the small corners follow the glass arc exactly and the big ones twice it, the same proportion the desktop window wears; the compose box keeps clear of the gesture pill, and for now the perimeter hairline stays visible so the fit can be checked by eye.
- Photon's own clock now keeps counting while the phone sleeps: it had been following a clock that stops during suspend, so after a long sleep every stamped request ran minutes behind and the server refused log submissions ("timestamp outside valid window") — the same message a phone with a genuinely wrong clock sees.
- A phone whose clock is off by more than a minute can attest and submit logs again: the requests are stamped with photon's own time, which the app already keeps independent of the system clock, instead of the clock the banner is warning you about.
- Android touch is honest about gestures: a pinch no longer snaps to whichever finger lifted last and jerks the screen, and once a finger has scrolled or zoomed nothing gets selected on release — a tap is a tap only if the finger stayed put.
- On a link so slow that a repaired packet would arrive too late to play, the wave stops asking for live repairs and lets the recording collect them at the end instead — the repair traffic was drowning what little bandwidth such a link had.
- The twelve dozenal digits are typeable: in the dozenal base a row of glyph keys sits above the message box while you compose, a tap inserts one, and the Base page has a pill that copies all twelve to the clipboard for pasting anywhere in photon.
- Settings has a Wave page: this device's hearing (an earpiece trim in stops on a bar with a tick per stop, six stops each way, quiet-min to loud-max, live during a wave — one stop doubles or halves what this device plays, for phones whose earpieces sit outside what the rocker can reach — with the route and rocker beside it), this device's voice (what each microphone's calibration has learned, a forget pill, and a "measure now" that listens to a sentence and stores the result), the last wave's stats in plain words (path, round trip, loss and recovery, the rate ladder, the level plan's aim), and the wave preferences — ring and vibrate on incoming, hold every wave here, and whether raw audio may be tried beyond the local network.
- Before you attest, the orb's Security page now offers Wipe: a phone that was someone else's, or a handle nobody will type again, can be cleared to a blank slate without the old handle, and the hint says what stays true afterwards.
- The Base page, with arabic numerals selected, now explains what base ten is: where the numerals came from, how recent zero is, that other bases exist, and why photon's magnitudes are counted the way a slide rule multiplies.
- WebP pictures open in the colour-managed viewer with live exposure, and the viewer recognises every picture by its bytes rather than its file name.
- The wave's self-aim correction now fires at the same threshold as its first step, so an energetic greeting or a hesitant first word can no longer leave a wave a few decibels off for its whole length.
## v98

- Atoms and molecules: tap New atom on the contacts screen to found a conversation that is yours alone, titled or not, and it is an atom; open its panel and press Create a molecule! to offer a friend a bond over the conversation you already have with them, and the moment they tap Bind it is a molecule — the same thing under a different count, the way a lone hydrogen becomes H₂.
- Nobody owns a molecule, nobody can bind you into one, anyone bound in can bring in anyone they know, and only you can remove yourself; the title is a label anyone can change, the real identity is a random number minted at founding, so a name can never be squatted, sold, or stolen.
- Every message in a molecule is encrypted once on your own lane and sent to every member, each member's device holds its own key bundle, and leaving posts your signed departure while the others mint a new key you will not hold.
- The contacts screen filters among friends, atoms and molecules; Settings has a Conversations page that explains all of this in plain words and holds the default for what newcomers may see.
- The language list grew to sixteen, and every one of them speaks atoms and molecules.

- Fewer tiny gaps on a busy Wi-Fi: the playback buffer no longer sheds the small bursts of early-arriving audio that home Wi-Fi delivers (it was shedding them, then running dry a moment later), and the loss loop now aims below its ceiling instead of sitting exactly on it — a few more milliseconds of buffer for a much steadier voice.
- The self-aim's first step needs a plausibly loud voice before it trusts itself, so a quiet first word can no longer set the level hot for the next twenty seconds.
- The wave's self-aim waits for real speech: it needs four seconds of sound that moves the way a voice does before it trusts a measurement, so breath and handling before the conversation starts can no longer aim the level wrong, and it allows itself one correction later if the first aim proves badly off.
- After a Wi-Fi stall the backlog of the other person's voice is shed from the pauses, not from the words — before, a few seconds of stall could cut whole phrases out of what you heard.
- A wave answered while the ringback was still winding down could go out silent — your side heard them, they heard nothing — because the ringback's cleanup and the wave's start fought over the microphone; the session now has one owner at a time and a refused microphone open is retried.
- Opening a conversation asks the contact if they are there and gives them one second: no answer and the header shows offline right away, flipping back the moment they respond.
- The wave's ear for "is this speech?" is now relative to the room: it tracks this wave's own quiet and counts only sound well above it, so background noise can never be mistaken for a voice and crank the send level, and the quiet itself — measured, not the manufacturer's claim — seeds the level for a microphone the app has never heard speak.
- A wave now aims its send level by listening to itself: a few seconds in, once it has heard enough of your actual voice, it corrects its gain once to put you exactly on the plan — so a quiet posture no longer makes you inaudible and a stale calibration no longer makes you crackle, whatever the last wave measured.
- The volume readout the wave's diagnostics rely on now reads the control that actually governs the wave's loudness, as a plain fraction of full — vendor loudness curves had it reporting near-mute on phones that sounded fine.
- The crackling wave is fixed: a voice calibration learned from quiet test waves could drive the send level far past the plan and pin every syllable against the ceiling — the gain is now capped, and a calibration that a real wave proves badly wrong is replaced on the spot instead of nudged toward the truth over many waves.

## v97

- A wave on Android now starts on your headset when one is connected — wired first, then Bluetooth, then the earpiece — instead of ignoring it, and a new pill on the wave screen shows the device that is playing and cycles through the available outputs when you tap it.
- Waves connect away from home: when your phone changes networks — leaving the house, dropping to cellular, carrier-shared addresses — it re-learns its public address right away, and again at the moment you dial if it still has none, where before both sides could sit silent for half a minute aiming at a dead address.
- Waves ride congestion by watching delay the way it actually behaves: a steadily climbing round trip means the link is over capacity, so the wave drops its rate in one jump to just under what the link measured, and it will not climb again until the delay flattens out.
- The two ends of a wave now tell each other what actually arrived: your send rate answers to the far side's losses instead of your own, loss with no delay building behind it is treated as radio noise rather than congestion, and raw uncompressed audio only runs after a clean loss-free stretch and steps back down the moment the listener starts starving.
- Settings has a Vault page: capacity, the space occupied with its live and reclaimable split, entries held, the lifetime write odometer, commits survived, and a plain health verdict.
- Seeking works on a wave that is selected and playing — press picks the playhead up, release plays from there.
- Sending a picture shows its progress: the preview wipes in from the left as the pieces land, and the bar tracks the whole transfer instead of repeating one piece's.
- The keyboard gets out of the way when a wave or beam rings in.
- The screen blanks at your ear and only at your ear: on the earpiece the proximity sensor turns the display off, on speaker or headset it never does, and answering no longer leaves the screen fighting to stay lit for the rest of the wave.
- Desktop launch no longer hangs while attachments settle into the vault — the two-minute freeze on a large vault is gone.
- Groundwork for group conversations — one shared root delivered over the friendships you already have, membership as signed records — is landing under the hood; nothing visible in the app yet.

## v96

- Waves connect the instant they are answered: your voice flows from the first captured frame, and an answer now always reaches the origin (it rides the relay like the ring does), so "answered on one side, silent on the other" is gone.
- The level plan, the way the telephone network ran it: the microphone is read raw at 24-bit and calibrated per device and per input (the calibration follows your device through your fleet settings, so it survives a reinstall), scaled once by a fixed constant, and a shout rounds smoothly into the ceiling instead of crackling. Every wave transmits at the same known loudness; the volume rocker on the listening phone is the only adjustment, and it governs the wave while it rides the earpiece.
- Nothing touches your voice on the way out: no gate, no ducking, no automatic level. Echo is handled on the listening side — while your mic is hot the other person is turned down in your speaker for that moment, the speaker is held where their echo stays under −36 dB, and the far room's quiet is quiet. None of it is recorded; a kept wave holds every party as they sounded.
- Raw PCM ("plaid") runs wherever the path has headroom, not only on a LAN: a wave climbs to it while the round trip holds steady and steps back to the codec at the first sign of loss. Same-room waves now run it in both directions.
- Audio arithmetic is exact: every gain in the playback path is one integer scale that carries its remainder to the next sample, so quiet audio keeps its bottom bits and a gain of one is provably untouched. Image previews fold the same way.
- A lost stretch of audio fades out and fades back in instead of clicking at either edge.
- Android remembers your zoom. The pinch scale you set was saved but never applied on the next launch; it is now.
- The top-left orb is half again as large; the text beside it is unchanged.
- A wave on the timeline is its waveform and nothing else, hairline to hairline. Tap it to select it, and the options appear: play, wave back, beam back, export, replicate, discard. Playing takes those two taps and never starts from a scroll or a stray touch on the band.
- Playing a wave you recorded on this very device no longer says "fetching from your devices".
- A wave that is already carrying audio keeps its working path: a moment of silence no longer makes either side re-aim at a different address, and an address push that names the address already in use is ignored instead of bouncing between the two phones.
- Opening the vault is instant again: it reads the index and nothing else, where it had been reading every kept wave in full at every launch.
## v95

- Waveforms are rendered a new way, everywhere they appear: every stored sample lands in its screen column at its own height, and the edge pixels are shaded by how many of them reach that row, so the contour is smooth at any width with nothing invented and nothing thrown away.
- Waveform colour is now the balance of three tuned voice bands — warmth below 240 Hz reads red, presence around 2.4 kHz reads green, sibilance and air above 8 kHz read blue — as vivid in a whisper as in a shout.
- A wave now records your voice clean, before echo ducking touches it, and the ducking itself is saved as data beside it; the other side's card gets your true waveform, not the ducked one.
- Keeping a wave is near-instant now: the recording is written once during the wave at archive quality, so the keep packages it instead of re-encoding it, and recordings take a fraction of the space they did.
- A wave's waveform card colours in seconds after hangup on both sides — the envelope travels ahead of the audio.
- Drop a song into any conversation and the row IS its waveform, left channel up, right channel down; tap it for the options and the play button, tap play to listen, tap along the band to seek while it plays.
- Pictures and songs travel without their filenames; a picture is the picture and a song is its waveform, and nothing about your camera or your files rides along.
- On the desktop, opening a picture opens it in opsin, with exposure and the full raw pipeline; the in-app viewer stays for phones.
- The viewer is a real full screen now: while it is open the conversation underneath stops being drawn entirely, which also ends the black-rectangle open.
- The reaction buttons and the option buttons are dark with bright labels, as they were always meant to be, instead of blinding.
- A wave no longer appears twice on the timeline when your other devices lived the same wave.
- Old kept recordings and their previews from before this version do not play or draw; the recording format changed for all of the above and takes no baggage along.
- The wave screen's ring reads cyan for a same-network wave that runs over IPv6, not just over a private IPv4 address.
- When the other side's phone changes network mid-wave, yours now sends its own address straight back and tries every address it knows for them, so a wave can pick up again on mobile data instead of dropping.
- The earpiece route is kept only where it keeps the low-latency audio path; a phone whose vendor audio policy claims voice streams falls back to the loudspeaker at full speed rather than the earpiece at 40 ms.
- Waves on Android play through the earpiece, the way a telephone earpiece does, while keeping the same low-latency audio path; the volume rocker adjusts the earpiece during a wave and media the rest of the time.
## v94

- Presence pings to a friend with several devices are now booked against the device that owns each address, so a good answer from one of their other devices no longer counts as a mismatch and gets re-asked forever.
- Waveforms are drawn the way Lumis draws its histogram: folded at four sub-columns per pixel and lit by coverage at the tip, so the bars are anti-aliased in both directions instead of stair-stepped.
- The option buttons under a message are now near-black, each with a hint of its verb's colour.
- The "photon isn't responding" prompt at launch is gone: the vault now opens on a worker thread while the launch screen stays responsive, instead of holding the main thread for several seconds as the vault grew with kept waves.
- The wave screen now repaints once a second while a wave runs, so the timer, the live stats and the path ring keep up; the ring also reads cyan on the same network as it should, where it stayed green before.
- The stream filter button no longer hides behind message rows.
- Tapping beside an attachment opens its details: name, type, size and dimensions with the time up top, and reply, save and delete below, every option a real button.
- An attachment row is now just the attachment: the picture, the first lines of a code or text file, or the waveform, with no size or hint line. Tap the picture or the code to open it; tap the row beside it for reply, save and delete.
## v93

- Fixed a crash on Android that could hit right after answering a wave, when a background network event ran the app's tick on the wrong thread.
- An attachment or wave that nobody answers for is asked for again every twenty seconds instead of showing "fetching" forever.
- Waveforms are brighter and truer: bar height is the actual loudness against one fixed scale for everyone, and colour is the balance of low, middle and high frequencies in the voice, vivid whether the moment is quiet or loud.
- A wave that has already ended can no longer ring again when its original ring arrives late over the relay.
- A hangup, a ring and a reconnect signal now travel on the path the wave's audio is using, and always carry a relay copy, so the other side hears you hang up and rings when you wave back even when your address book points at a different one of their devices.
- The wave screen's avatar now wears the presence ring in the colour of the path the wave is actually on: cyan on the same network, green across the internet, amber while it has no direct route yet.
- A phone that changes network mid-wave now tells the other side straight away, from Android's own network signal and from the first five seconds of silence, instead of ringing a dead address for thirty seconds.
- The doubling scale is now a pure logarithm: one second, one bit, one wavelength read Zil, and every age and size reads one digit lower than before (an hour is Stelor, a byte Ter, a megabyte ZilaStelor). Nothing reads as a word: "now" for an age, "empty" for a size.
- Hexadecimal is now linear everywhere: every timer, age and duration is a plain seconds count, a round trip is seconds with a hexadecimal fraction, and sizes are the bit count, so nothing on that base is scaled or split into minutes.
- The Base page now explains the scaling in plain words: what one number for how much means, why doublings, what "one" is on every scale, and a length legend from a hair to the observable universe, all in doublings of the hydrogen line's wavelength.
- A wave that starts without a route now exchanges addresses on its first tick instead of waiting on the presence cadence; the first mobile-to-home wave connected in the field but took 18 seconds to do it.

## v92

- Keeping a wave after hangup no longer crawls when the phone dozes: the phone stays awake for the transcode, which also runs lighter. A thirteen-minute wave that took 53 minutes to keep now takes about a minute.
- The Diagnostics log size reads in the current base like every other size.

- Kept waves now replicate to your other devices in pieces with resume, like other attachments; a 26 MB recording sent as one transfer never arrived at the desktop. Recordings kept before this update are re-packaged the first time a device asks for them.

- The ring around an avatar is thick enough to read at a glance, in the colour of how you are connected: cyan in the same room, blue radio-direct, green across the internet, amber relayed, and absent when offline.
- A wave in progress shows its own numbers on every build: the speed rung by name (sublight, light speed, ridiculous speed, ludicrous speed, plaid), the round trip, the loss out of 256, and the buffer depth, refreshed every second.

- A wave now tries to survive a network change: when audio stops arriving, each side aims its audio at the other's other known addresses in turn and sends its "I'm here" signal everywhere including the relay, instead of talking to the address that just died.

- When your phone changes network mid-wave it now tells the person you are talking to directly, over the relay, and their audio re-aims at once instead of hunting for you.
- Wave signalling refuses a repeated or stale frame, so a copy captured off the network cannot be replayed to redirect a wave.

- A wave now aims at the device that answered rather than at whichever of that person's devices was easiest to reach. A wave with someone's phone was being sent to their laptop, which is why a wave could show a healthy green ring and carry no sound at all.

- Waves now work between a phone on mobile data and a phone on home wi-fi. A device on a home network was telling everyone its public address was its home address, because the only devices watching it were on that same network, so a friend on mobile data had nowhere real to send audio. Messages still got through, which is why this looked like a wave-only fault.

- When your phone changes network it now tells the friends who could not find you, not just the ones who already could, and they answer with where they are, so a wave between mobile data and home wi-fi has both sides' real addresses after one exchange.
- A phone on home wi-fi no longer mistakes its home address for its public one, and forgets its old public address when it changes networks.


## v91

- An idle screen on Android no longer spends a third of a core keeping itself awake: the app's housekeeping ran at every display refresh, and several pieces of it (a socket lookup, a key derivation per contact, a peer-list scan) were needlessly repeated 119 times a second. They now run once, and an idle screen asks for frames at a slower cadence until you touch it.

- Kept waves now record your microphone as captured, before the echo canceller and the ducking, and store each party as its own full-quality Opus stream, so a recording is one clean generation from the raw source rather than a re-encode of what went over the wire.
- The hangup exchange that fetches the last stretch of a wave from the other side now waits for the other side's fresh count and says goodbye before leaving, so both recordings get their final second instead of one side timing out.
- The wave histogram averages in the log domain and is folded once per width instead of every frame, which removes the spikes and the drag the histogram put on scrolling.

- The wave histogram's unplayed part is now solid at half brightness and playing simply brightens it; the translucent ghost and the floating edge pixels are gone.
- Samsung phones no longer redraw and post the screen on every idle frame.

- A wave to a friend you have no direct path to now rings: the ring signals ride the relay when no direct route exists, and a ring that arrived by the message lane no longer gives up after three seconds waiting for direct beats. Three rings in a row failed this way in the field.
- Leaving a conversation, or switching to another one, stops a wave that was playing.

- Opening a picture now renders it through opsin's colour pipeline: camera RAW and DNG with their own colour matrices, JPEG XL, JPEG and the rest, all as one linear image in photon's colour space. An exposure row under the picture moves it by half stops, resets it, or shows clipping, live.

## v90

- A wave's buffering now follows the actual loss on the link instead of ratcheting up on every stumble: it settles as low as the link allows, holds loss to about one packet in two hundred and fifty-six, and fades over the rest. Every packet also measures the round trip, so the log says how far the other end really is.
- A conversation holding attachments or kept waves draws at full speed again: the screen used to ask the vault about every file on every frame, which cost most of a second per frame with a few recordings in view.
- Pictures show their true colours on Android (red and blue were swapped in previews and the viewer).
- A held picture, text file or kept wave now offers Save beside Open or Play, so downloading and viewing are separate taps.

- A kept wave no longer carries the link's holes: every packet you lost is asked back from the other side while the wave runs, and the last stretch is fetched right after hangup, so the recording is whole even when the live sound stumbled.
- The wave card's histogram is logarithmic now, with the other party above the line and you below it, each scaled to their own loudest moment.

- Security gains Kill: one tap drops your identity and ends photon on the spot, nothing deleted; launch again and type your handle to come back.
- A native crash on Android now reports where it died: the crashing thread's frames are decoded from the system's crash record at the next start, the last minutes of the log are saved as the process dies, and the fault handler is armed once the log folder is known, which it never was before.

- The log keeps its last half minute even when Android kills the app outright: the in-memory batch writes through once it is thirty seconds old, so an unresponsive-app kill no longer erases what led up to it.
- Installing an update no longer copies the package on the screen thread, which could hold the app unresponsive for seconds right after the install prompt.

- Starting photon on a phone no longer stalls for five seconds: the vault's two mirrors were being compared block by block at every open, which grew with every kept wave and was what tripped Android's "not responding" prompt. Mirrors that already agree skip the comparison.
- The attach button wears a dove for now; attachments may become pigeons.

- When the screen keeps redrawing with nothing changing, the log now says so every five seconds and names what asked for the redraws, so the next report can point at the cause.

## v89

- Attachments know what they are: a picture, a camera RAW, a video, a sound, text, code, an archive, a program or a document, read from the file's own bytes, with a matching mark on the bubble.
- A picture shows a small preview on the bubble the moment it is sent, on every device, before the file itself arrives; a sharper preview follows, and tapping opens a viewer with zoom, pan, arrows between pictures, the full-size original on request, and Save. Camera RAW files (DNG and the common makers) and JPEG XL preview too.
- Text and code files show their first lines on the bubble and open in a reader.
- Files of any size send: large ones travel in pieces, a broken transfer resumes where it stopped, and saving never holds the whole file in memory. The old 25 MB limit is gone.
- Programs and archives never run: they save, and the bubble says what they are.
- A re-pairing started by a friend now finishes on every one of your devices, not only on theirs: a sibling's routine chain sync during the exchange no longer marks the friend as done and quietly cancels the finish, which was what left the two of you on different keys in the first place.
- Two phones that ended up on different friendship keys after a re-pair no longer stay silent at each other: the one whose fleet holds nothing newer now runs a fresh pairing itself instead of waiting forever, and messages resume once it completes.
- On a home network a wave now climbs past the top compressed rate to plain uncompressed audio: no codec in the path, a lost packet is a five-millisecond blip rather than added delay, and the recording keeps the full audio.
- A wave answered by a phone that re-keyed the friendship moments earlier now connects: the answer travels under the same key the ring arrived on, so a one-step key mismatch between two phones no longer strands it.
- Dialing right as the offer commits no longer leaves the ring without its keep-alive, which made the other phone stop ringing after three seconds.
- In dozenal and hex, a file or recording size shows as its doubling count in bits, the same rule as the time-ago figure: one byte is four, a kilobyte fourteen, a megabyte two dozen.
## v88

- Nothing you type becomes a link on its own: a web address stays plain text until you press the purple link button beside send.
- On desktop, pasting a web address onto selected text turns that text into a link.
- The link button shortens the address to its plain name, keeps the full address behind it, and hands the name back selected: type a name of your own over it, or press space to keep it; backspace puts the plain address back.
- Links in messages are bold purple, and open only after a confirmation that shows the full address.
- Alerts at the bottom of the contact and attest screens now stack, and the update notice stays until the update is on.
- The update notice only appears while automatic checking is enabled.
- Settings rows wrap at the pane edge under a large font instead of running off it.
- A wave is one entry in the conversation, not two: the outcome and length show at once, and the recording folds into the same card when it is kept.
- A kept wave shows its sound as a two-sided waveform, yours above and theirs below: tap it to play from there, drag to scrub, tap the glyph to stop.
- A pill in the conversation's top bar filters the stream to all, waves only, or text only.
- Zooming holds the content under the pointer still instead of anchoring the page at its top.
- A Dozenal page joins settings, named Dozenal, Hexadecimal, or Arabic for whichever base is on: three pills to pick the base, the why, the digit cheat sheet, and a legend for how long ago things were.
- Hexadecimal is a third base for every number on screen, with plain 0 to F digits.
- In dozenal mode a message's age is one number, how many times a second has doubled since it: Zila Zil ago is an hour, and the Dozenal page lists the rest.

## v87

- Waves on Android run on a new audio path with far lower latency, measured against the phone's own hardware floor.
- An existing conversation can be re-keyed in place without losing anything, and the fleet's ceremony owner is chosen automatically.
- Two devices that had drifted onto different keys for one friend now converge on their own.
- A wave no longer drops the instant it is answered.
- A stale copy of a friendship on a wiped device can no longer block repairs for the rest of the fleet.

## v86

- Lock, Wipe, Release and Revoke each mean one thing, and a fleet of one greys out the two that need another device.
- The fleet page names the path a device is reached on: LAN, WAN, direct or relay.
- Buttons wrap like text on every screen, and every number honours the dozenal or decimal setting.
- Fonts are bundled, so the same symbols render on every device and colour glyphs render in colour.
- A message no longer waits a second to send, and a delivered message is always acknowledged.
- Answering a wave from the notification, or with the screen off, brings up the wave screen.
- Storage no longer reports itself degraded after a full reinstall.
