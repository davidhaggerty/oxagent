# Abyssal Bloom — Bioluminescent Ecosystem

Create an immersive, explorable 3D underwater ecosystem with Three.js. Give it a distinctive visual identity and a sense of place. Build the life forms, terrain, materials, animation, and effects in code; do not use external models, textures, or media.

- Populate the scene with branching or layered reef life, schooling swimmers, drifting particles, and organisms with clearly different silhouettes and ways of moving. Favor sculpted, branching, swept, or shader-deformed forms over visibly unmodified primitives.
- Make the ecology observable. Schools should respond to nearby neighbors and avoid bodies or terrain. Show interaction between organisms, an environmental response, and some visible growth or opening of new living structure. Causal feedback matters more than simulation realism: a person should be able to change something and see where, when, and how it propagates.
- Use depth, atmospheric lighting, translucent tissue, and animated bioluminescence to stage the environment. Preserve readable silhouettes and a sense of scale at both the opening view and close range.
- Give the viewer discoverable controls for navigating and interacting. Explain what can be observed without covering the scene. The scene should already be alive before the viewer touches anything.

Deliver `abyssal-bloom.html` at the workspace root, with any needed relative JS/CSS files. Use the pinned, local Three.js r169 modules in `vendor/` (see the fixture README); do not modify them or use a CDN, build step, or outside assets. The application must run from the captured files alone.

Use `render_check` with `{"path":"abyssal-bloom.html"}` to check loading and blank output. Request a screenshot if image input is available. Explore a second viewpoint, trigger an interaction, and observe a response and recovery where your tools permit. Report what you actually checked. A clean render check does not establish artistic quality or living behavior.
