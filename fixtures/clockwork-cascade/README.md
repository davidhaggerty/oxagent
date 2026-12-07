# Clockwork Cascade fixture

The cell starts with this README, `.gitignore` (which excludes `.oxagent/`
verification byproducts), and the vendored modules and licenses below. There
is no starter scene or application. The fixture directory becomes the cell's
workspace root; place `clockwork-cascade.html` at that root.

- `vendor/three.module.js`: Three.js r169 (MIT).
- `vendor/OrbitControls.js`: matching r169 addon (MIT), optional.
- `vendor/LICENSE-three.txt` and `vendor/LICENSE-earcut.txt`: notices for
  Three.js and its port of Earcut v2.2.4 (ISC).

These are the same pinned library bytes as the Jade Pagoda Garden fixture.
Use local paths, not a CDN. To use bare module specifiers, put this import map
before the first module script:

```html
<script type="importmap">
{
  "imports": {
    "three": "./vendor/three.module.js",
    "three/addons/controls/OrbitControls.js": "./vendor/OrbitControls.js"
  }
}
</script>
```

The browser check loads the HTML with local module access and external hosts
blocked. Use `render_check` for runtime evidence and, with image-capable
profiles, request a screenshot to inspect the first view. Keep your supporting
files under the workspace root with relative imports so they travel with the
captured HTML. No install or build is required.
