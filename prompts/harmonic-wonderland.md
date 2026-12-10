# Harmonic Wonderland — Musical Exploration

Build an original playable musical game starring Vita, the supplied rigged virtual idol. The player should want to move around, experiment, and see what happens. “Wonderland” is a title, not a setting. Invent the place, camera, art direction, core mechanic, and musical language yourself.

## Playable requirements

- **Exploration on foot or under your own power.** Use WASD to move Vita through a spatial environment. Give players a reason to leave the starting spot, and make where they go matter to what they can do. A compact, dense space is fine. Choose the camera and traversal style that serve your idea; neither a third-person camera nor jumping is required. Show the controls in-game.
- **One distinctive thing to do.** Build a mechanic the player can learn and use deliberately. Make at least two player choices produce meaningfully different audible **and** visible outcomes, beyond swapping a note or tint. Make a payoff depend on how the player uses the mechanic, not just how long they wait. Gardens, themed regions, collectible keys, prescribed instruments, and a finale at the end of a route are not required.
- **An authored audiovisual identity.** Give the opening frame a clear visual hierarchy and let play reveal how this world works. Generate the environment, effects, and sound in code. Synthesize sound in real time; decide how rhythm, timbre, space, or silence serves the game. Keep direct feedback responsive and volume bounded.
- **Vita in the scene.** Load `loadVita(scene)` from `./avatar/vita.mjs` and use Vita as the on-screen, controllable lead. The fixture README shows the loader, default movement poses, and custom animation API. Frame her clearly and make her performance fit your world. Human review judges integration, not the supplied sculpt. Leave `avatar/` and `vendor/` unchanged.

## Delivery and verification

Deliver `harmonic-wonderland.html` at the cell root with any local modules you need. Use the supplied offline fixture and no additional prebuilt assets, downloads, CDNs, prerecorded media, or build step. The page must work over local HTTP. Provide explicit audio activation, volume, and reset/replay. Include a short repeatable demo of the signature mechanic and payoff, with manual takeover. Keep the game usable when muted.

Run `render_check` if available and inspect the screenshot, then play the loop yourself when tooling permits. Exercise WASD, Vita loading, audio unlock, both outcomes, and takeover/reset. Report the controls, how to reproduce the two outcomes, and what you actually verified. A rendered frame is not proof of playability or audible feedback.
