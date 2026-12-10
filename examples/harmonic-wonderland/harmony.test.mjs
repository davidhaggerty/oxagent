import test from 'node:test';
import assert from 'node:assert/strict';
import {arrangements, beatAt, chordAt, midiAt} from './harmony.mjs';

const expected = [
  [0,2,4,5,7,9,11], [0,3,5,7,10], [0,2,3,5,7,8,11], [0,2,4,7,9]
];
for (const [region, arrangement] of arrangements.entries()) {
  const {name, tonic} = arrangement, notes = expected[region];
  const pitchClass = midi => ((midi-tonic)%12+12)%12;
  test(`${name}: instrument, chord and beat notes stay in scale`, () => {
    assert.deepEqual(notes.map((_,degree)=>midiAt(region,degree)-tonic),notes);
    assert.equal(midiAt(region,-1),tonic+notes.at(-1)-12);
    for(let degree=-12;degree<20;degree++)for(const octave of [-2,-1,0,1]) {
      assert.ok(notes.includes(pitchClass(midiAt(region,degree,octave))));
    }
    for(let bar=0;bar<12;bar++)for(let tick=0;tick<16;tick++) {
      for(const note of beatAt(region,tick,bar,true))if(note.degree!==undefined) {
        assert.ok(notes.includes(pitchClass(midiAt(region,note.degree,note.octave))));
      }

    }
  });
  test(`${name}: groove has downbeat, backbeat, and chord-root bass`, () => {
    assert.equal(beatAt(region,14,0,false).some(e=>e.kind==='wing'),false);
    assert.equal(beatAt(region,14,0,true).some(e=>e.kind==='wing'),true);
    assert.equal(beatAt(region,14,0,true,true).some(e=>e.kind==='wing'),false);
    for(let bar=0;bar<4;bar++) {
      const downbeat=beatAt(region,0,bar,false);
      assert.ok(downbeat.some(e=>e.kind==='kick'));
      assert.equal(downbeat.find(e=>e.kind==='bass').degree,chordAt(region,bar)[0]);
      for(const tick of [4,12]) assert.ok(beatAt(region,tick,bar,false).some(e=>e.kind==='snare'));
    }
  });
}
