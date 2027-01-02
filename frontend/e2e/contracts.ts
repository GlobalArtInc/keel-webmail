import { readdirSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import Ajv2020, { ValidateFunction } from 'ajv/dist/2020';

const directory = join(__dirname, '..', '..', 'contracts');
const ajv = new Ajv2020({ strict: false, allErrors: true });
ajv.addFormat('uint32', true);
ajv.addFormat('uint64', true);

const validators = new Map<string, ValidateFunction>(
  readdirSync(directory)
    .filter((file) => file.endsWith('.json'))
    .map((file) => {
      const schema = JSON.parse(readFileSync(join(directory, file), 'utf8'));
      return [file.replace(/\.json$/, ''), ajv.compile(schema)];
    }),
);

export type Contract =
  | 'Act'
  | 'Changes'
  | 'Contents'
  | 'Event'
  | 'Failure'
  | 'Folders'
  | 'Letters'
  | 'Me'
  | 'NewUpload'
  | 'Quote'
  | 'Send'
  | 'Sent'
  | 'SignIn'
  | 'Upload';

export function breaks(contract: Contract, value: unknown): string | null {
  const validate = validators.get(contract);
  if (!validate) {
    return `there is no contract ${contract}`;
  }
  return validate(value) ? null : `${contract}: ${ajv.errorsText(validate.errors)}`;
}
