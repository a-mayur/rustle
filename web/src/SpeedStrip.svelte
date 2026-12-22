<script>
  import { duration, eta, speed } from './lib/format.js';

  let { jobs, history } = $props();
  const running = $derived(jobs.filter((j) => j.status === 'running'));
  const connections = $derived(running.reduce((n, j) => n + j.active_connections, 0));
  const left = $derived(running.length ? Math.max(...running.map(eta)) : Infinity);
  const peak = $derived(Math.max(...history));
  // viewBox is 59 x 40, with 2 units of headroom for the stroke.
  const line = $derived(history.map((v, i) => `${i},${40 - (peak ? (v / peak) * 38 : 0)}`).join(' '));
</script>

<section class="strip" aria-label="Transfer summary">
  <dl>
    <div><dt>Speed</dt><dd class="big">{speed(history.at(-1))}</dd></div>
    <div><dt>Connections</dt><dd>{connections}</dd></div>
    <div><dt>Time left</dt><dd>{duration(left)}</dd></div>
  </dl>
  <figure>
    <svg viewBox="0 0 59 40" preserveAspectRatio="none" role="img" aria-label="Download speed over the last minute">
      <polygon points="0,40 {line} 59,40" />
      <polyline points={line} />
    </svg>
    <figcaption><span>Last 60 s</span> <span>Peak {speed(peak)}</span></figcaption>
  </figure>
</section>
