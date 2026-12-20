export const markerStyle = `
button.affine-ext-marker {
  position: absolute;
  inset-inline-end: calc(-26px - var(--marker-index) * 26px);
  top: 0;
  padding: 4px;
  width: 25px;
  height: 25px;
  border: 0;
  border-radius: 6px;
  cursor: pointer;
  color: var(--affine-primary-color, #1e96eb);
  background: transparent;
}
button.affine-ext-marker svg {
  width: 100%;
  height: 100%;
  fill: none;
  stroke: currentColor;
  stroke-width: 1.75;
  stroke-linejoin: round;
}
button.affine-ext-marker:hover {
  background: var(--affine-hover-color, #8882);
}
@media (max-width: 640px) {
  button.affine-ext-marker {
    inset-inline-end: calc(-16px + var(--marker-index) * 30px);
    width: 30px;
    height: 32px;
    touch-action: manipulation;
  }
  .affine-block-component:has(> .affine-ext-marker) {
    padding-inline-end: calc(var(--affine-ext-marker-count, 1) * 30px - 12px);
  }
}
`;
