export function Glyph({ path }: { path?: string }) {
  return (
    <svg
      viewBox="0 0 24 24"
      width="20"
      height="20"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.7"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
    >
      <path d={path ?? 'M4 5h6v6H4zM14 5h6v6h-6zM4 15h6v6H4zM17 15v6m-3-3h6'} />
    </svg>
  );
}
