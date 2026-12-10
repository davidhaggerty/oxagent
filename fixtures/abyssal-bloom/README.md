# Abyssal Bloom fixture

This workspace starts with only these instructions, a `.gitignore`, and the
pinned Three.js r187 build: `vendor/three.module.js` plus the
`vendor/three.core.js` core module it re-exports (both files must stay there),
its optional matching OrbitControls addon, and license notices. Put
`abyssal-bloom.html` at the workspace root. Do not edit `vendor/` or load
external assets. Use local module paths, for example:

```html
<script type="importmap">
{"imports":{"three":"./vendor/three.module.js"}}
</script>
<script type="module">
import * as THREE from 'three';
import {OrbitControls} from './vendor/OrbitControls.js';
</script>
```

Keep any supporting files under the workspace root. The browser check has local module access but no external hosts. No install or build is required.
