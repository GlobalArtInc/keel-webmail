export type Deed =
  | 'delete'
  | {
      flags: Marks;
    }
  | {
      move: Target;
    };
export type Mark = 'seen' | 'flagged' | 'answered' | 'forwarded';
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
export type Flag = 'seen' | 'flagged' | 'answered' | 'forwarded' | 'draft' | 'deleted';
export type Role = 'inbox' | 'drafts' | 'sent' | 'junk' | 'trash' | 'archive';
export type MailEvent =
  | {
      box: string;
      folder: string;
    }
  | {
      box: string;
      poll: boolean;
    };

export interface Act {
  folder: string;
  uidValidity: number;
  uids: number[];
  action: Deed;
}
export interface Marks {
  add?: Mark[];
  remove?: Mark[];
}
export interface Target {
  to: string;
}
export interface Changes {
  uidValidity: number;
  highestModSeq?: string | null;
  total: number;
  changed: Flagged[];
  vanished: number[];
  added: Letter[];
  reload: boolean;
}
export interface Flagged {
  uid: number;
  flags: Flag[];
}
export interface Letter {
  uid: number;
  flags: Flag[];
  from?: Person | null;
  to: Person[];
  subject: string;
  received?: string | null;
  hasAttachments: boolean;
  size: number;
  start: string;
}
export interface Person {
  name: string;
  address: string;
}
export interface Failure {
  code: Code;
  retryAfter?: number | null;
}
export interface Folder {
  folder: string;
  name: string;
  parent?: string | null;
  role?: Role | null;
  canOpen: boolean;
  total?: number | null;
  unread?: number | null;
}
export interface Folders {
  folders: Folder[];
}
export interface Letters {
  uidValidity: number;
  highestModSeq?: string | null;
  total: number;
  next?: string | null;
  letters: Letter[];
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
