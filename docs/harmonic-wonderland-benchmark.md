# Harmonic Wonderland benchmark

The public OxMark template for building an original musical exploration game starring Vita. See the [candidate brief](../prompts/harmonic-wonderland.md) and [offline fixture](../fixtures/harmonic-wonderland-v3/README.md).

| Contract | Value |
|---|---|
| Template / version | `harmonic-wonderland` / 4 |
| Task | `harmonic-wonderland:musical_fantasy_world` |
| Entry point | `harmonic-wonderland.html` at the cell root |
| Dependencies | Vendored Three.js r187, optional OrbitControls, and the supplied Vita virtual idol rig; no network |
| Verdict | Human review only; one render-check nudge, no automated score |

Create and run the public template:

```sh
oxagent benchmark create --template harmonic-wonderland
oxagent benchmark run harmonic-wonderland --in-process --samples 1 --cell-concurrency 1 \
  --agent LOCAL_PROFILE --agent CLOUD_PROFILE
```

Saved definitions with runs are immutable. If the canonical ID is already in use locally, create a local copy of the same template with `--new-id harmonic-wonderland-v4` and run that ID instead. This does not add another public template. Keep historical variants separate when comparing results.

Revision 4 fixes Vita and WASD movement but leaves the setting, camera, traversal details, musical language, and signature mechanic to the candidate. It reuses the offline fixture from revision 3: [Vita](../fixtures/harmonic-wonderland-v3/avatar/CREDITS.md) is a CC0 virtual idol from the VRoid Project. The fixture contains no world, soundtrack, or game loop. The garden below is only one reference, not the target to reproduce.

Review at a common viewport and comparable volume:

- **Creative identity:** Is there a distinct premise and a coherent visual and musical language? Judge how Vita is framed and animated, not the supplied model.
- **Exploration:** Does WASD give responsive control over Vita? Does moving through the space change what the player can discover or do?
- **Expressive play:** Try two deliberate choices. Are their audible and visible outcomes meaningfully different? Can you make the payoff happen yourself? More regions, pickups, or effects are not points on their own.
- **Usability:** Does audio unlock reliably? Can you take over the demo and reset for a comparable replay? Does the game stay playable while muted?

A successful render check supplies load evidence, not a judgment about motion, audio or interaction.

## Play the reference

The [reference implementation](../examples/harmonic-wonderland/harmonic-wonderland.html) is not a scored result and is not present in the candidate workspace. From the repository root:

```sh
python3 -m http.server 4173 --bind 127.0.0.1
```

Open `http://127.0.0.1:4173/examples/harmonic-wonderland/harmonic-wonderland.html` in a WebGL 2 browser. Click **Enable audio**, then use WASD or arrow keys to walk, Shift to run, Space to jump, and E to resonate near an instrument. Drag to orbit and scroll to zoom. Vita is the playable lead; the regional guardian figurines remain part of the scenery. Follow the path from the Petal Overture through the Tideglass Pools and Prism Conservatory; collect the three motifs by interacting, then approach the Crown. **Play tour** resets the simulation and takes the same route with cinematic camera cues. Movement, jump, interact, or camera input gives control back to you. **Reset** returns to the garden entrance and preserves audio preferences.

### How the reference makes music

The reference assigns C major to the flower garden, A minor pentatonic to the pools, A harmonic minor to the conservatory, and C major pentatonic to the Crown. Key changes wait for a bar boundary; direct hits sound immediately in the current scale. The score layers synthesized kick, snare and hi-hat with bass and chords on a sixteenth-note grid. Motion fills in the groove. The HUD shows the active key, target BPM and beat; the path lights, sky and Crown respond to the same clock. The candidate brief leaves these musical choices to the model.
