# Harmonic Wonderland fixture

Create `harmonic-wonderland.html` at the cell root. Import the pinned local Three.js r187 build from `./vendor/three.module.js` (its `three.core.js` core module sits beside it and must stay there). The matching OrbitControls addon is optional. Do not modify `vendor/` or use network assets, a CDN, or a build step. Serve the cell over local HTTP.

## Supplied heroine

Use the original cel-painted heroine from `./figurine.mjs`. Keep `figurine.mjs` and `vendor/` unchanged. The module takes the same Three.js namespace your world uses and does not load any assets:

```js
import * as THREE from './vendor/three.module.js';
import { createFigurine } from './figurine.mjs';

const actor = createFigurine(THREE, scene);
actor.root.position.set(x, groundY, z);
actor.root.rotation.y = heading; // Radians, facing +Z when heading is zero.
actor.pose(elapsedSeconds, deltaSeconds, stridePhase, speed01, airborne, verticalSpeed, acceleration);
```

The origin is at the feet, height is about 2.1 world units, and `root` is the scene group you move. In `pose`, use seconds, a stride phase in radians, speed normalized to 0–1, a boolean airborne flag, and signed vertical speed and forward acceleration. Advance stride phase according to ground speed; at rest, pass speed `0`. Call `actor.reset()` to clear spring motion on replay; reposition the root and pose it on the next simulation step. Use hemisphere and directional light for the cel-painted shading.
