# Harmonic Wonderland — virtual idol fixture

Only the avatar kit and its local libraries are supplied; there is no example world, mechanic, soundtrack or UI in this fixture. See [asset credits](avatar/CREDITS.md).

```js
import * as THREE from './vendor/three.module.js';
import {loadVita} from './avatar/vita.mjs';
const actor = await loadVita(scene);
actor.root.position.set(x, groundHeight, z);
actor.root.rotation.y = heading;  // Radians; +Z is forward at heading zero.
actor.pose(time, dt, stride, speed01, airborne, verticalSpeed, acceleration);
```

The default actor is about 2.15 units tall (including her cyber ears). `loadVita(scene, {height, signal})` accepts an optional height and `AbortSignal`. For the supplied motion, pass elapsed and delta seconds, a stride phase in radians (advance it with motion), normalized speed, airborne flag, signed vertical speed, and signed forward acceleration. Call `reset()` after repositioning for a replay; `dispose()` removes the actor and releases its assets. For custom animation, use `actor.vrm` for the normalized humanoid bones, expressions and spring-bone manager. If you drive the rig directly instead of calling `pose`, call `actor.vrm.update(dt)` once per frame. MToon uses scene lighting; a hemisphere light and a directional light are a good starting point.

Serve from local HTTP. Keep the packaged `avatar/` files and `vendor/` unchanged; they work offline and must accompany the entry point when it is captured. Do not copy the asset bytes into the entry HTML.
