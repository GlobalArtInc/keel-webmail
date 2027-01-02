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
  | 'internal';
export type Role = 'inbox' | 'drafts' | 'sent' | 'junk' | 'trash' | 'archive';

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
}
export interface SignIn {
  login: string;
  password: string;
  remember?: boolean;
}
