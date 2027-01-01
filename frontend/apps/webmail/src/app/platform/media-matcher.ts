import { MediaMatcher } from '@angular/cdk/layout';
import { Injectable, Provider } from '@angular/core';

@Injectable()
export class PlainMediaMatcher extends MediaMatcher {
  override matchMedia(query: string): MediaQueryList {
    return window.matchMedia(query);
  }
}

export function providePlainMediaMatcher(): Provider {
  return { provide: MediaMatcher, useClass: PlainMediaMatcher };
}
