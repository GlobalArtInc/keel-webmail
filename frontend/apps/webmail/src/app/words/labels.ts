import { inject, Provider } from '@angular/core';
import { PHX_DEFAULT_LABELS, PHX_LABELS, PhxLabels } from '@globalart/phoenix-ui';
import { Words } from './words';

export function provideMailLabels(): Provider {
  return {
    provide: PHX_LABELS,
    useFactory: (): PhxLabels => {
      const words = inject(Words);
      const remove = words.t('webmail.compose.remove_file', { name: '' }).trim();
      return {
        ...PHX_DEFAULT_LABELS,
        loading: words.t('webmail.common.loading'),
        retry: words.t('webmail.common.retry'),
        close: words.t('webmail.common.close'),
        cancel: words.t('webmail.common.cancel'),
        more: words.t('webmail.common.more'),
        menu: words.t('webmail.folders.title'),
        showPassword: words.t('webmail.signin.show_password'),
        hidePassword: words.t('webmail.signin.hide_password'),
        notifications: words.t('webmail.title'),
        remove,
        removeFile: remove,
      };
    },
  };
}
