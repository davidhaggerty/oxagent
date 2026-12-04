Load a local audio file (wav, mp3) into the conversation as an audio input the model hears.

- `path` is workspace-relative or absolute; masked operator state dirs are rejected.
- WAV and MP3 are the containers the inline part carries — convert anything else first (`ffmpeg -i in.ogg out.mp3`).
- The clip attaches to your next turn automatically; nothing else is returned.
- Use it to judge audio the run or a project just produced: a rendered sample, a synthesizer patch, a game SFX.
