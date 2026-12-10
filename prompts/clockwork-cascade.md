# Clockwork Cascade — Procedural Kinetic Sculpture

Create an intricate, visually compelling, animated 3D clockwork marble machine using Three.js.

Imagine a kinetic sculpture in which marbles continuously travel through an interconnected system of mechanical components. The machine should be both an artistic composition and a convincing demonstration of mechanical and spatial reasoning.

Your creation should include:

- A continuous marble circuit with a clearly understandable descent and return mechanism.
- Curved ramps, spiral tracks, and transitions between different elevations.
- Rotating gears and coordinated mechanical components.
- A mechanical lifting mechanism that returns marbles to a higher elevation.
- At least five distinct stages or mechanisms within the marble journey.
- A cohesive and distinctive artistic direction.
- Carefully considered materials, lighting, shadows, and environmental composition.

Pay particular attention to spatial and mechanical accuracy. Marbles should convincingly follow the physical structure of the machine. Tracks should connect correctly, mechanical components should align, and moving objects should avoid unintended intersections, clipping, floating, or teleportation.

Mechanical movements should appear coordinated and purposeful. Where gears interact, their placement, rotation direction, and relative speeds should be visually convincing.

The marble’s movement should be consistent with the geometry of the tracks and the operation of the mechanisms. Changes in elevation, acceleration, and direction should make physical sense.

You may use deterministic, mathematically driven animation instead of a full physics simulation, provided the resulting motion is convincing and spatially consistent.

Express your own creativity. You are free to choose the architectural style, materials, color palette, mechanical design, environment, complexity, and artistic presentation. The result could resemble an intricate clockmaker’s invention, a futuristic kinetic sculpture, a fantastical mechanical landscape, or something entirely original.

Go beyond a basic demonstration of geometric primitives. Aim to create something visually memorable that rewards close inspection and remains interesting from multiple viewing angles.

Provide intuitive camera controls that allow the viewer to inspect the machine from different perspectives.

All geometry, materials, and animations must be generated programmatically. Do not download external models, textures, animations, or prebuilt scenes.

The final deliverable must be a working HTML-based Three.js application that can be loaded in a browser. The machine should animate continuously without requiring manual intervention.

Test your implementation, inspect the results using available tools, and refine the scene before completing the task.

## Workspace and delivery

- Write `clockwork-cascade.html` at the workspace root. Prefer inline CSS and scene code when practical; you may split your own code into local files. Use relative paths and keep every required file in the workspace. The captured application must run without the original session, a build step, a required dev server, or network access.
- Use the pinned Three.js r187 build in `./vendor/three.module.js` and, if desired, the matching `./vendor/OrbitControls.js`. See `README.md` for the import map. Do not modify the vendored files or use a CDN. This is not a voxel brief: procedural meshes, curves, custom shaders, instancing, physically based materials, shadows, particles, and post-processing are all welcome.
- Provide a finished default view with the machine in motion and working drag-to-orbit and zoom controls. Prefer elapsed-time animation and seeded randomness where practical so the initial view and machine layout reproduce on reload.

## Test and refine

- Call `render_check` with `{"path":"clockwork-cascade.html"}` to check loading, browser errors and blank output. If image input is supported, request `"screenshot": true` to inspect framing and detail. A syntax check or single screenshot does not prove continuous motion or mechanical accuracy.
- Check at least one full circuit, including lift pickup and release, the loop seam, and the view from another angle where your tools permit. Reload to check startup and reproducibility. Fix issues you find and report what you actually verified, including anything you could not check.
- The browser check records technical evidence, not an art score. A person evaluates spatial accuracy and marble trajectories, mechanical coordination, animation, originality, geometric detail, materials, lighting, and composition using the saved application.
