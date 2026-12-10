import {midiAt} from './harmony.mjs';

const hz = midi => 440 * 2 ** ((midi - 69) / 12);
export class Score {
  context = null;
  volume = .6;
  enabled = false;
  voices = new Set();
  async toggle() {
    if (!this.context) this.build();
    const next = !this.enabled;
    if (next) await this.context.resume();
    else await this.context.suspend();
    this.enabled = next;
    return next;
  }
  build() {
    const Context = window.AudioContext || window.webkitAudioContext;
    if (!Context) throw new Error('Web Audio is unavailable');
    const c = this.context = new Context();
    const make = (name, value) => {
      const g = c.createGain(); g.gain.value = value; this[name] = g; return g;
    };
    const main = make('main', this.volume * .78), bus = make('bus', 1);
    const limiter = c.createDynamicsCompressor();
    limiter.threshold.value = -17; limiter.ratio.value = 12;
    bus.connect(limiter).connect(main).connect(c.destination);
    const rev = this.rev = c.createConvolver(), ir = c.createBuffer(2, c.sampleRate * 2, c.sampleRate);
    let state = 47;
    const noise = () => ((state = (Math.imul(state, 1664525) + 1013904223) >>> 0) / 2147483648 - 1);
    for (let channel = 0; channel < 2; channel++) {
      const data = ir.getChannelData(channel);
      for (let i = 0; i < data.length; i++) data[i] = noise() * (1 - i / data.length) ** 3;
    }
    rev.buffer = ir;
    const delay = this.delay = c.createDelay(1), filter = c.createBiquadFilter();
    delay.delayTime.value = .28; filter.type = 'lowpass'; filter.frequency.value = 2700;
    const feedback = make('feedback', .28);
    delay.connect(filter).connect(feedback).connect(delay);
    this.wet = make('wet', .26); this.wet.connect(rev).connect(limiter);
    this.echo = make('echo', .12); this.echo.connect(delay); filter.connect(limiter);
    this.noise = c.createBuffer(1, c.sampleRate, c.sampleRate);
    const data = this.noise.getChannelData(0);
    for (let i = 0; i < data.length; i++) data[i] = noise();
  }
  setVolume(value) {
    this.volume = value;
    if (this.context) this.main.gain.setTargetAtTime(value * .78, this.context.currentTime, .04);
  }
  tempo(value) {
    if (this.context) this.delay.delayTime.setTargetAtTime(30 / value, this.context.currentTime, .12);
  }
  play(kind, {degree = 0, region = 0, octave = 0, strength = .65, pan = 0, distance = 0, size = 1, offset = 0} = {}) {
    const c = this.context;
    if (!this.enabled || c.state !== 'running' || this.voices.size >= 28) return;
    const t = c.currentTime + .005 + offset, nodes = [], starters = [], grains = [];
    const keep = node => (nodes.push(node), node);
    const f = hz(midiAt(region, degree, octave - (size > 1.4 ? 1 : 0)));
    const balance = keep(c.createStereoPanner()), envelope = keep(c.createGain());
    const amp = Math.min(1, strength) / (1 + distance * .09);
    balance.pan.value = Math.max(-.95, Math.min(.95, pan));
    envelope.connect(balance); balance.connect(this.bus);
    if (!['kick','bass','hat'].includes(kind)) { balance.connect(this.wet); balance.connect(this.echo); }
    const osc = (frequency, type, gain, out = envelope) => {
      const o = keep(c.createOscillator()), g = keep(c.createGain());
      o.type = type; o.frequency.setValueAtTime(frequency, t); g.gain.value = gain;
      o.connect(g).connect(out); starters.push(o); return o;
    };
    let duration = .7, attack = .008, level = .28;
    const filteredNoise = (type, frequency, duration, gain, q = .7) => {
      const source = keep(c.createBufferSource()), filter = keep(c.createBiquadFilter()), g = keep(c.createGain());
      source.buffer = this.noise; filter.type = type; filter.frequency.value = frequency; filter.Q.value = q;
      g.gain.setValueAtTime(gain,t); g.gain.exponentialRampToValueAtTime(.0002,t+duration);
      source.connect(filter).connect(g).connect(envelope);source.start(t,.17,duration);grains.push(source);
    };
    if (kind === 'kick') {
      duration = .31; attack = .003; level = .75;
      const o = osc(143,'sine',1);
      o.frequency.exponentialRampToValueAtTime(43,t+.075);
      filteredNoise('lowpass',1160,.019,.18);
    } else if (kind === 'snare') {
      duration = .19; attack = .003; level = .44;
      filteredNoise('bandpass',1840,.16,1.1,1.1);
      filteredNoise('highpass',4350,.104,.31);
      const o = osc(181,'triangle',.23);
      o.frequency.exponentialRampToValueAtTime(144,t+.045);
    } else if (kind === 'hat') {
      duration = .072; attack = .002; level = .31;
      filteredNoise('highpass',6750,.064,1.25);
      for (const [f, g] of [[4921,.085],[7829,.05],[9059,.035]]) osc(f,'square',g);
    } else if (kind === 'bass') {
      duration = .38; attack = .016; level = .38;
      const lp = keep(c.createBiquadFilter());lp.type='lowpass';lp.Q.value=1.25;
      lp.frequency.setValueAtTime(480+amp*315,t);lp.frequency.exponentialRampToValueAtTime(115,t+.32);lp.connect(envelope);
      osc(f,'sine',.71);osc(f,'triangle',.8,lp);osc(f*2,'sawtooth',.27,lp);
    } else if (kind === 'crystal' || kind === 'bell') {
      duration = kind === 'bell' ? 2 : 1.15;
      const carrier = osc(f, 'sine', .8), mod = osc(f * (kind === 'bell' ? 2.76 : 2), 'sine', 1);
      const depth = keep(c.createGain());
      depth.gain.setValueAtTime(f * (.4 + amp * 1.8), t);
      depth.gain.exponentialRampToValueAtTime(1, t + duration * .85);
      mod.connect(depth).connect(carrier.frequency);
      if (kind === 'bell') osc(f * 2.01, 'sine', .16);
    } else if (kind === 'petal' || kind === 'wing') {
      duration = kind === 'wing' ? .5 : 1.05; attack = .026;
      [1,.28,.11,.04].forEach((gain,i) => osc(f * (i + 1), 'sine', gain));
    } else if (kind === 'cap' || kind === 'step') {
      duration = kind === 'cap' ? .73 : .19; level = kind === 'cap' ? .54 : .32;
      const base = kind === 'cap' ? f / 2 : 52 + 23 * amp;
      const kick = osc(base * 1.55, 'sine', .95);
      kick.frequency.exponentialRampToValueAtTime(base, t + .11);
      osc(base * 2.03,'triangle',.25);
    } else if (kind === 'grit') {
      duration = .14; level = .29;
      const o = osc(f * 2.05, 'triangle', .63);
      o.frequency.exponentialRampToValueAtTime(f * 1.5, t + .075);
      osc(f * 3.31, 'sine', .24);
    } else if (kind === 'water') {
      duration = .45; level = .32;
      for (let i = 0; i < 5; i++) {
        const source = keep(c.createBufferSource()), grain = keep(c.createGain()), bp = keep(c.createBiquadFilter());
        const start = t + i * (.035 + .01 * (1-amp));
        source.buffer = this.noise; bp.type = 'bandpass'; bp.Q.value = 8 + i;
        bp.frequency.setValueAtTime(f * (2.5 + i * .6), start);
        bp.frequency.exponentialRampToValueAtTime(f * 4.6, start + .055);
        grain.gain.setValueAtTime(0, start); grain.gain.linearRampToValueAtTime(1.2, start + .013);
        grain.gain.exponentialRampToValueAtTime(.001, start + .09);
        source.connect(bp).connect(grain).connect(envelope); source.start(start, i * .12, .095);
        grains.push(source);
      }
      const drop = osc(f * 1.35, 'sine', .32);
      drop.frequency.exponentialRampToValueAtTime(f, t + .12);
    } else {
      duration = 2.6; attack = .21; level = .13;
      const lp = keep(c.createBiquadFilter()); lp.type = 'lowpass'; lp.Q.value = 1.5;
      lp.frequency.setValueAtTime(920, t); lp.frequency.exponentialRampToValueAtTime(360, t + 2.4); lp.connect(envelope);
      for (const cents of [-7, 6]) osc(f / 2 * 2 ** (cents / 1200), 'sawtooth', .3, lp);
      osc(f, 'triangle', .32, lp);
    }
    envelope.gain.setValueAtTime(.0001, t);
    envelope.gain.exponentialRampToValueAtTime(.001 + level * amp, t + attack);
    envelope.gain.exponentialRampToValueAtTime(.0001, t + duration);
    const voice = {stop: () => {
      this.voices.delete(voice);
      for (const node of nodes) node.disconnect();
      for (const node of [...starters, ...grains]) { node.onended = null; node.stop(); }
    }};
    this.voices.add(voice);
    for (const node of starters) { node.start(t); node.stop(t + duration + .03); }
    const tail = starters[0] ?? grains[0];
    tail.onended = () => {
      this.voices.delete(voice);
      for (const node of nodes) node.disconnect();
    };
  }
  clear() {
    for (const voice of this.voices) voice.stop();
    if (this.context) {
      const now = this.context.currentTime, ir = this.rev.buffer;
      this.rev.buffer = null; this.rev.buffer = ir;
      this.feedback.gain.cancelScheduledValues(now);
      this.feedback.gain.setValueAtTime(0,now);
      this.feedback.gain.setTargetAtTime(.28,now+1,.10);
    }
  }
  dispose() { this.clear(); if (this.context && this.context.state !== 'closed') void this.context.close(); }
}
