import { readFileSync } from 'node:fs'
import { format } from 'prettier'

try {
  const content = await format(readFileSync(0, 'utf8'), { filepath: process.argv[2] })
  if (Buffer.byteLength(content, 'utf8') > 1_000_000) throw new Error('formatted file is larger than 1 MB')
  process.stdout.write(content)
} catch (error) {
  process.stderr.write(String(error.message ?? error).slice(0, 4096))
  process.exitCode = 1
}
