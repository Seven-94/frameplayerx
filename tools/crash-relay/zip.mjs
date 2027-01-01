import { crc32 } from "node:zlib";

// A zip of `files` ({ name, data }), stored as they are. It has no dates, so
// the same files always make the same zip.
export function zip(files) {
  const parts = [];
  const directory = [];
  let at = 0;
  for (const { name, data } of files) {
    const path = Buffer.from(name);
    // What a file's own header and its line in the directory both have.
    const about = Buffer.alloc(26);
    about.writeUInt16LE(20, 0); // needs version 2.0
    about.writeUInt16LE(0x21, 8); // 1 January 1980, the first day there is
    about.writeUInt32LE(crc32(data), 10);
    about.writeUInt32LE(data.length, 14);
    about.writeUInt32LE(data.length, 18);
    about.writeUInt16LE(path.length, 22);
    const line = Buffer.alloc(46);
    line.write("PK\x01\x02", "latin1");
    line.writeUInt16LE(20, 4);
    about.copy(line, 6);
    line.writeUInt32LE(at, 42);
    directory.push(line, path);
    const file = Buffer.concat([Buffer.from("PK\x03\x04", "latin1"), about, path, data]);
    parts.push(file);
    at += file.length;
  }
  const lines = Buffer.concat(directory);
  const end = Buffer.alloc(22);
  end.write("PK\x05\x06", "latin1");
  end.writeUInt16LE(files.length, 8);
  end.writeUInt16LE(files.length, 10);
  end.writeUInt32LE(lines.length, 12);
  end.writeUInt32LE(at, 16);
  return Buffer.concat([...parts, lines, end]);
}
