# Abyssal Bloom benchmark

A public OxMark template for building an interactive, fully procedural underwater ecosystem. The [candidate prompt](../prompts/abyssal-bloom.md) is embedded in the template. The [workspace fixture](../fixtures/abyssal-bloom/README.md) provides Three.js r187 and OrbitControls, but no starter scene, reference, or external assets.

| Contract | Value |
|---|---|
| Template / version | `abyssal-bloom` / 1 |
| Task | `abyssal-bloom:bioluminescent_ecosystem` |
| Deliverable | `abyssal-bloom.html` at the workspace root, plus any local dependencies |
| Budget | 280 iterations; 5,400 seconds |
| Browser check | `abyssal-bloom.html`; no external hosts; one fix-it nudge |
| Scoring | Human review only; render check records technical evidence, not a score |

```sh
oxagent benchmark create --template abyssal-bloom
oxagent benchmark run abyssal-bloom --in-process --samples 1 --cell-concurrency 1 \
  --agent LOCAL_PROFILE --agent CLOUD_PROFILE
```

## Review the result

Compare two viewpoints, including the opening frame. Watch the ecosystem undisturbed, then trigger an interaction and look for a local response and recovery. Use the same observations for each entry:

- **Art direction:** distinctive silhouettes, procedural detail that holds up nearby, and readable lighting and depth.
- **Motion and ecology:** convincing collective motion, different locomotion across species, evidence of avoidance and cross-species interaction, visible growth, and a response to an environmental change. Look for actual feedback, not just unrelated animation loops.
- **Interaction:** discoverable controls, smooth navigation, and feedback that makes the cause and effect understandable.
- **Delivery:** complete local application with no missing assets, unexpected network requests, or browser errors. Keep technical evidence separate from the human rating.

## Play the reference app

The [reference implementation](../examples/abyssal-bloom/abyssal-bloom.html) is an example, not a scored model result. It lives outside the candidate workspace. To run it locally, serve the repository root:

```sh
python3 -m http.server 4173 --bind 127.0.0.1
```

Open `http://127.0.0.1:4173/examples/abyssal-bloom/abyssal-bloom.html` in a WebGL 2 browser. Drag to orbit, scroll or pinch to zoom, and use the field-note buttons for close views. Select **Glass fans** and send a food pulse to see translucent fronds unfold. Change the current to see fans bend and suspended food drift. The shoal steers around jellies and rocks, and nearby fish make jelly bells contract. Use **Pause** to inspect a still frame; reduced-motion users start paused.
