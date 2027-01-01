import {
  ApplicationConfig,
  inject,
  provideAppInitializer,
  provideZoneChangeDetection,
} from '@angular/core';
import { providePhoenixIcons } from '@globalart/phoenix-ui';
import { provideAdoptedStyles } from './platform/adopted-styles';
import { providePlainMediaMatcher } from './platform/media-matcher';
import { provideMailLabels } from './words/labels';
import { Words } from './words/words';

export const appConfig: ApplicationConfig = {
  providers: [
    provideZoneChangeDetection({ eventCoalescing: true }),
    provideAdoptedStyles(),
    providePlainMediaMatcher(),
    providePhoenixIcons(),
    provideAppInitializer(() => inject(Words).load()),
    provideMailLabels(),
  ],
};
