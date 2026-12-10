# Harmonic Wonderland benchmark

The public OxMark template for building an original musical exploration game around a lead character the model authors itself. See the [candidate brief](../prompts/harmonic-wonderland.md) and [offline fixture](../fixtures/harmonic-wonderland/README.md).

| Contract | Value |
|---|---|
| Template / version | `harmonic-wonderland` / 5 |
| Task | `harmonic-wonderland:musical_fantasy_world` |
| Entry point | `harmonic-wonderland.html` at the cell root |
| Dependencies | Vendored Three.js r187 and optional OrbitControls; the lead, art and motion are authored in code; no network |
| Verdict | Human review only; one render-check nudge, no automated score |

Create and run the public template:

```sh
oxagent benchmark create --template harmonic-wonderland
oxagent benchmark run harmonic-wonderland --in-process --samples 1 --cell-concurrency 1 \
  --agent LOCAL_PROFILE --agent CLOUD_PROFILE
```

Saved definitions with runs are immutable. If the canonical ID is already in use locally, create a local copy of the same template with `--new-id harmonic-wonderland-v5` and run that ID instead. This does not add another public template. Keep historical variants separate when comparing results.

Revision 5 fixes WASD movement, the pinned three.js build, and the demand that the playable lead be authored in code; the setting, character, camera, traversal details, musical language, and signature mechanic stay with the candidate. The fixture ships the vendored library and nothing else — no model, rig, or textures — so a supplied cast cannot carry a cell. The garden below is only one reference, not the target to reproduce.

Review at a common viewport and comparable volume:

- **Creative identity:** Is there a distinct premise and a coherent visual and musical language? Judge the character the model built and how it is framed and animated.
- **Exploration:** Does WASD give responsive control over the lead? Does moving through the space change what the player can discover or do?
- **The lead:** Does the character read as anime-styled and deliberate — silhouette, face, costume, hair and cloth — with walk, run, jump and idle poses that hold up, or does it read as a placeholder capsule?
- **Expressive play:** Try two deliberate choices. Are their audible and visible outcomes meaningfully different? Can you make the payoff happen yourself? More regions, pickups, or effects are not points on their own.
- **Usability:** Does audio unlock reliably? Can you take over the demo and reset for a comparable replay? Does the game stay playable while muted?

A successful render check supplies load evidence, not a judgment about motion, audio or interaction.

## Play the reference

The [reference implementation](../examples/harmonic-wonderland/harmonic-wonderland.html) is not a scored result and is not present in the candidate workspace. From the repository root:

```sh
python3 -m http.server 4173 --bind 127.0.0.1
```

Open `http://127.0.0.1:4173/examples/harmonic-wonderland/harmonic-wonderland.html` in a WebGL 2 browser. Click **Enable audio**, then use WASD or arrow keys to walk, Shift to run, Space to jump, and E to resonate near an instrument. Drag to orbit and scroll to zoom. The playable lead is authored by the reference build itself, in [character.mjs](../examples/harmonic-wonderland/character.mjs). Follow the path from the Petal Overture through the Tideglass Pools and Prism Conservatory; collect the three motifs by interacting, then approach the Crown. **Play tour** resets the simulation and takes the same route with cinematic camera cues. Movement, jump, interact, or camera input gives control back to you. **Reset** returns to the garden entrance and preserves audio preferences.

### How the reference makes music

The reference assigns C major to the flower garden, A minor pentatonic to the pools, A harmonic minor to the conservatory, and C major pentatonic to the Crown. Key changes wait for a bar boundary; direct hits sound immediately in the current scale. The score layers synthesized kick, snare and hi-hat with bass and chords on a sixteenth-note grid. Motion fills in the groove. The HUD shows the active key, target BPM and beat; the path lights, sky and Crown respond to the same clock. The candidate brief leaves these musical choices to the model.
