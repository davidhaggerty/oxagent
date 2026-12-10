const mod = (n, d) => ((n % d) + d) % d;
export const scales = {
  major: [0, 2, 4, 5, 7, 9, 11],
  minorPentatonic: [0, 3, 5, 7, 10],
  harmonicMinor: [0, 2, 3, 5, 7, 8, 11],
  majorPentatonic: [0, 2, 4, 7, 9],
};
// Progressions are expressed in scale degrees, including the pentatonic voicings.
export const arrangements = [
  {name:'C major', tonic:60, scale:'major', bpm:88, chords:[[0,2,4,6],[5,7,9,11],[3,5,7,9],[4,6,8,10]], kick:[0,10], snare:[4,12], hat:[2,6,10,14], bass:[0,7,10], motif:[0,2,4,6,4,2]},
  {name:'A minor pentatonic', tonic:57, scale:'minorPentatonic', bpm:99, chords:[[0,1,3,4],[4,6,7,9],[2,3,4,6],[3,4,5,7]], kick:[0,6,10], snare:[4,12], hat:[2,5,8,10,14,15], bass:[0,6,8,14], motif:[0,1,3,4,3,2]},
  {name:'A harmonic minor', tonic:57, scale:'harmonicMinor', bpm:114, chords:[[0,2,4,8],[5,7,9,11],[3,5,7,9],[4,6,8,10]], kick:[0,7,8,11], snare:[4,12], hat:[2,3,6,10,13,14,15], bass:[0,3,7,8,11,14], motif:[0,2,4,5,6,7]},
  {name:'C major pentatonic', tonic:60, scale:'majorPentatonic', bpm:96, chords:[[0,2,3,4],[4,5,7,8],[1,3,4,5],[3,4,5,7]], kick:[0,6,8,10], snare:[4,12], hat:[2,3,6,8,10,11,14,15], bass:[0,6,8,10,14], motif:[0,1,2,3,4,5]},
];
export function chordAt(region, bar) {
  const {chords} = arrangements[region];
  return chords[mod(bar, chords.length)];
}
export function midiAt(region, degree, octave = 0) {
  const {tonic, scale} = arrangements[region], notes = scales[scale];
  return tonic + notes[mod(degree, notes.length)] + 12 * (Math.floor(degree / notes.length) + octave);
}
export function beatAt(region, tick, bar, playing, finale = false) {
  const a = arrangements[region], chord = chordAt(region, bar), events = [];
  if (tick === 0) for (const degree of chord.slice(1)) events.push({kind:'pad', degree, octave:0, strength:.51});
  if (a.kick.includes(tick)) events.push({kind:'kick', strength:tick === 0 ? .9 : .49});
  if (a.snare.includes(tick)) events.push({kind:'snare', strength:.64});
  if (a.hat.includes(tick) && (playing || finale || tick % 4 === 2)) events.push({kind:'hat', strength:tick % 4 === 2 ? .48 : .31});
  if (a.bass.includes(tick)) events.push({kind:'bass', degree:chord[tick === 0 || tick === 8 ? 0 : tick === 14 ? 2 : 1], octave:-2, strength:tick % 4 === 0 ? .77 : .47});
  if (!finale && (tick === 3 || tick === 11 || playing && tick === 14)) {
    events.push({kind:'wing', degree:a.motif[mod(bar * 2 + (tick === 3 ? 0 : tick === 11 ? 1 : 2), a.motif.length)], octave:1, strength:.52});
  }
  return events;
}
