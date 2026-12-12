/** Drive the native JSON-RPC runtime through the TypeScript SDK source. */
import { readFile, writeFile } from 'node:fs/promises'
import { pathToFileURL } from 'node:url'
import type { HarnessClientOptions, SdkUserQuestionRequest, SdkUserQuestionResult } from '../../../../packages/sdk/client/src/index.ts'

const config = JSON.parse(await readFile(process.argv[2], 'utf8'))
const { HydraHarness } = await import(pathToFileURL(`${config.repo}/packages/sdk/client/src/index.ts`).href)
const questions: Array<{ request: SdkUserQuestionRequest; answer: SdkUserQuestionResult; aborted: boolean }> = []
const answerQuestion: NonNullable<HarnessClientOptions['onUserQuestion']> = async (request, { signal }) => {
  if (!(signal instanceof AbortSignal) || signal.aborted || request.sessionId !== config.sessionId) {
    throw new Error('Plan review callback has invalid session or cancellation context')
  }
  const question = request.questions[0]
  if (request.questions.length !== 1 || question?.intent?.kind !== 'plan-review') {
    throw new Error('Expected one typed plan-review question')
  }
  const decision = config.questionDecisions[questions.length]
  const selected = decision === 'approve' ? question.intent.approve
    : question.options?.find(option => option.label !== question.intent?.approve)?.label
  if (!selected || !['approve', 'reject'].includes(decision)) throw new Error('Unexpected plan review decision')
  const answer = { answers: [{ id: question.id, selected: decision === 'approve' ? [selected] : [],
    ...(decision === 'reject' ? { custom: config.questionFeedback } : {}) }] }
  questions.push({ request, answer, aborted: signal.aborted })
  return answer
}
const harness = new HydraHarness({
  launch: {
    command: config.launchCommand ?? config.host,
    args: config.launchArgs ?? ['jsonrpc'],
    cwd: config.workspace,
    env: { ...process.env, ...config.runtimeEnv },
    requestTimeoutMs: 30_000,
  },
  cwd: config.workspace,
  ...(config.questionDecisions ? { onUserQuestion: answerQuestion } : {}),
})
try {
  const run = (input: Parameters<typeof harness.run>[0]) => harness.run(input, {
    sessionId: config.sessionId,
    timeZone: 'UTC',
  })
  const results = []
  if (config.runs) {
    for (const input of config.runs) results.push(await run(input))
  }
  const result = config.runs
    ? { runs: results, ...(config.questionDecisions ? { questions } : {}) }
    : await run(config.input ?? config.prompt ?? 'Declare report.txt as the final deliverable.')
  await writeFile(config.output, `${JSON.stringify(result, null, 2)}\n`)
} finally {
  await harness.close()
}
