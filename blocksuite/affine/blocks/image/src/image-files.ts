// `file-type` reads at most this many bytes from the start of a file.
const FILE_TYPE_SAMPLE_SIZE = 4100;

async function detectImageType(file: File) {
  try {
    const buffer = await file.slice(0, FILE_TYPE_SAMPLE_SIZE).arrayBuffer();
    const FileType = await import('file-type');
    const fileType = await FileType.fileTypeFromBuffer(buffer);
    return fileType?.mime.startsWith('image/') ? fileType.mime : null;
  } catch (error) {
    // Skip this file only, so the other files in the batch are still inserted.
    console.error(`Failed to detect the type of ${file.name}`, error);
    return null;
  }
}

/**
 * Keeps the image files. A file with no MIME type is kept when its content is
 * an image, and comes back with that type set. Some pickers give files no type,
 * e.g. `showOpenFilePicker()` in the Android WebView.
 */
export async function normalizeImageFiles(files: File[]): Promise<File[]> {
  const images = await Promise.all(
    files.map(async file => {
      if (file.type) {
        return file.type.startsWith('image/') ? file : null;
      }

      const type = await detectImageType(file);
      if (!type) return null;

      return new File([file], file.name, {
        type,
        lastModified: file.lastModified,
      });
    })
  );

  return images.filter(file => file !== null);
}
