# Harmonic Wonderland fixture

Create `harmonic-wonderland.html` at the cell root. The fixture ships the vendored library and nothing else: the playable lead, every mesh, and the animation are authored in the page. Import the pinned local Three.js r187 build from `./vendor/three.module.js` (its `three.core.js` core module sits beside it and must stay there). The matching OrbitControls addon is optional. Do not modify `vendor/` or use network assets, a CDN, or a build step. Serve the cell over local HTTP.
