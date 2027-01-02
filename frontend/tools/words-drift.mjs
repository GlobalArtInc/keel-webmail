import { committed, LANGUAGES, published } from './words.mjs';

const PAUSES = [2000, 5000];
const NAMED = 10;

function warn(text) {
  const escaped = text.replaceAll('%', '%25').replaceAll('\r', '%0D').replaceAll('\n', '%0A');
  console.log(`::warning title=words::${escaped}`);
}

function differences(words) {
  return LANGUAGES.flatMap((language) => {
    const held = committed(language);
    const keys = new Set([...Object.keys(held), ...Object.keys(words[language])]);
    return [...keys]
      .filter((key) => held[key] !== words[language][key])
      .map((key) => `${language} ${key}`);
  });
}

async function compare() {
  let release;
  try {
    release = await published(PAUSES);
  } catch (error) {
    warn(`the words were not compared with the published release: ${error.message}`);
    return;
  }
  if (release.version === null) {
    warn('the words were not compared: there is no published release');
    return;
  }
  const differing = differences(release.words);
  if (differing.length === 0) {
    console.log(`the words are those of release ${release.version}`);
    return;
  }
  const named = differing.slice(0, NAMED).join(', ');
  const rest = differing.length > NAMED ? ', and others' : '';
  warn(
    `frontend/words differs from release ${release.version} in ${differing.length} texts: ${named}${rest}. Run pnpm words before a release.`,
  );
}

await compare();
