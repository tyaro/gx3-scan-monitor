<svelte:options namespace="svg" />

<script>
  let { device, x = 0, y = 0, width, height, onpick } = $props();
</script>

<rect class="device-picker" {x} {y} {width} {height} rx="3" role="button" tabindex="0"
  aria-label={'設備信号に ' + device + ' を選択'} onclick={() => onpick(device)}
  onkeydown={event => {
    if (event.key === 'Enter' || event.key === ' ') {
      event.preventDefault();
      onpick(device);
    }
  }}>
  <title>{device} を設備信号に選択</title>
</rect>

<style>
  .device-picker {fill:transparent;stroke:var(--banto-primary);stroke-width:1.5;stroke-dasharray:4 3;cursor:pointer}
  .device-picker:hover,.device-picker:focus-visible {stroke-width:2;stroke-dasharray:none}
</style>
