<script>
  const PATHS = {
    logo: 'M5 4v9M12 4v16M19 4v9',
    plus: 'M12 5v14M5 12h14',
    play: 'M7 4.5v15l12-7.5z',
    pause: 'M8 5v14M16 5v14',
    x: 'M6 6l12 12M18 6L6 18',
    gauge: 'M4 18a9 9 0 1 1 16 0M12 14l4-5',
    gear: 'M4 7h9M17 7h3M4 17h3M11 17h9M13 7a2 2 0 1 0 4 0a2 2 0 1 0-4 0M7 17a2 2 0 1 0 4 0a2 2 0 1 0-4 0',
    exit: 'M14 4h5v16h-5M4 12h10M10 8l4 4-4 4',
    trash: 'M4 7h16M9 7V4h6v3M6 7l1 13h10l1-13',
  };
  let { name } = $props();
</script>

<svg class="ic" viewBox="0 0 24 24" aria-hidden="true"><path d={PATHS[name]} /></svg>
