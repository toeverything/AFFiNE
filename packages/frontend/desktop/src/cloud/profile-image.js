/** Decode an image file and read back only the sizes used by the shell. */
export async function profile_image(bytes, mime, limits, upload) {
  const [
    thumbnailEdge,
    uploadEdge,
    uploadFallbackEdge,
    uploadBytes,
    maxEdge,
    maxPixels,
  ] = limits;
  const byteLength = bytes.byteLength;
  const url = URL.createObjectURL(new Blob([bytes], { type: mime }));
  try {
    const image = new Image();
    image.src = url;
    await image.decode();
    const width = image.naturalWidth;
    const height = image.naturalHeight;
    if (
      !width ||
      !height ||
      Math.max(width, height) > maxEdge ||
      width * height > maxPixels
    ) {
      throw new Error('The image dimensions are too large.');
    }
    const png = async (edge, upscale) => {
      const scale = Math.min(
        upscale ? Infinity : 1,
        edge / Math.max(width, height)
      );
      const canvas = new OffscreenCanvas(
        Math.max(1, Math.round(width * scale)),
        Math.max(1, Math.round(height * scale))
      );
      canvas
        .getContext('2d')
        .drawImage(image, 0, 0, canvas.width, canvas.height);
      const blob = await canvas.convertToBlob({ type: 'image/png' });
      return new Uint8Array(await blob.arrayBuffer());
    };
    const thumbnail = await png(thumbnailEdge, true);
    let reduced = null;
    if (
      upload &&
      (Math.max(width, height) > uploadEdge || byteLength > uploadBytes)
    ) {
      reduced = await png(uploadEdge, false);
      if (reduced.length > uploadBytes) {
        reduced = await png(uploadFallbackEdge, false);
      }
    }
    return [thumbnail, reduced];
  } finally {
    URL.revokeObjectURL(url);
  }
}
