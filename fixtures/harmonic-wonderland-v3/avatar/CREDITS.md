# Vita (ヴィータ)

Vita / AvatarSample_F (beta sample 3) was created by the VRoid Project (pixiv Inc.) and is dedicated to the public domain under [CC0 1.0](https://creativecommons.org/publicdomain/zero/1.0/). See the [publisher's license list](https://vroid.pixiv.help/api/v2/help_center/en-us/articles/4402614652569.json) and [Vita's character page](https://vroid.pixiv.help/hc/en-us/articles/360014900113).

The [pinned beta VRM export](https://github.com/madjin/vrm-samples/blob/e16eb187100149a315ad92c3c9968f1d5baa6c7d/vroid/beta/Vita.vrm) has SHA-256 `f2bf78f28a24e2f75f5ca0b6c3b646654c394e4b03592dfaa0d0633ef0972b4d` and declares `CC0` in its embedded metadata. The fixture retains the original geometry, textures, skinning, expressions, MToon settings and secondary animation; PNG atlases larger than 1024 pixels (and the unused thumbnail) were downsampled, and the binary was packed as three JavaScript data modules for offline artifact capture. Vita is not a Hatsune Miku model.

Three.js and its local GLTFLoader/BufferGeometryUtils/SkeletonUtils are r187 (MIT). The VRM loader is `@pixiv/three-vrm` 3.5.0 (MIT); imports in the vendored modules are redirected to the pinned local copy of Three.js. See `../vendor/` for the licenses.
