export type Deed =
  | 'delete'
  | {
      flags: Marks;
    }
  | {
      move: Target;
    };
export type Mark = 'seen' | 'flagged' | 'answered' | 'forwarded';
export type Flag = 'seen' | 'flagged' | 'answered' | 'forwarded' | 'draft' | 'deleted';
export type MailEvent =
  | {
      box: string;
      folder: string;
    }
  | {
      box: string;
      poll: boolean;
    };
export type Code =
  | 'bad_request'
  | 'wrong_origin'
  | 'not_found'
  | 'wrong_method'
  | 'sign_in_failed'
  | 'too_many_attempts'
  | 'mail_unavailable'
  | 'too_slow'
  | 'signed_out'
  | 'no_folder'
  | 'no_trash'
  | 'folder_changed'
  | 'too_many_streams'
  | 'no_sending'
  | 'recipients_refused'
  | 'letter_refused'
  | 'letter_too_large'
  | 'try_later'
  | 'no_room'
  | 'upload_gone'
  | 'original_gone'
  | 'internal';
export type Role = 'inbox' | 'drafts' | 'sent' | 'junk' | 'trash' | 'archive';
export type AnswerKind = 'reply' | 'forward';
export type SentState = 'sending' | 'sent' | 'sent_without_copy' | 'unknown';

export interface Marks {
  add?: Mark[];
  remove?: Mark[];
}
export interface Target {
  to: string;
}
export interface Act {
  action: Deed;
  folder: string;
  uidValidity: number;
  uids: number[];
}
export interface Flagged {
  flags: Flag[];
  uid: number;
}
export interface Letter {
  flags: Flag[];
  from?: Person | null;
  hasAttachments: boolean;
  received?: string | null;
  size: number;
  start: string;
  subject: string;
  to: Person[];
  uid: number;
}
export interface Person {
  address: string;
  name: string;
}
export interface Changes {
  added: Letter[];
  changed: Flagged[];
  highestModSeq?: string | null;
  reload: boolean;
  total: number;
  uidValidity: number;
  vanished: number[];
}
export interface Attachment {
  name: string;
  part: string;
  size: number;
  type: string;
}
export interface Contents {
  attachments: Attachment[];
  cc: Person[];
  from?: Person | null;
  hasMorePeople: boolean;
  hasRemotePictures: boolean;
  isReduced: boolean;
  replyTo: Person[];
  sent?: string | null;
  size: number;
  subject: string;
  to: Person[];
  uid: number;
}
export interface Failure {
  code: Code;
  recipients?: string[] | null;
  retryAfter?: number | null;
}
export interface Folder {
  canOpen: boolean;
  folder: string;
  name: string;
  parent?: string | null;
  role?: Role | null;
  total?: number | null;
  unread?: number | null;
}
export interface Folders {
  folders: Folder[];
}
export interface Letters {
  highestModSeq?: string | null;
  letters: Letter[];
  next?: string | null;
  total: number;
  uidValidity: number;
}
export interface Me {
  address: string;
  box: string;
  canSend?: boolean;
}
export interface NewUpload {
  name: string;
  size: number;
  type: string;
}
export interface Quote {
  isCut: boolean;
  text: string;
}
export interface Answers {
  folder: string;
  kind: AnswerKind;
  parts?: string[];
  uid: number;
  uidValidity: number;
}
export interface Recipient {
  address: string;
  name?: string;
}
export interface Send {
  answers?: Answers | null;
  bcc?: Recipient[];
  cc?: Recipient[];
  number: string;
  subject: string;
  text: string;
  to: Recipient[];
  uploads?: string[];
}
export interface Sent {
  state: SentState;
}
export interface SignIn {
  login: string;
  password: string;
  remember?: boolean;
}
export interface Upload {
  received: number;
  upload: string;
}
