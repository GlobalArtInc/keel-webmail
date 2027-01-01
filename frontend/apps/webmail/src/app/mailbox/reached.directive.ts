import { DestroyRef, Directive, ElementRef, inject, OnInit, output } from '@angular/core';

@Directive({ selector: '[mailReached]' })
export class ReachedDirective implements OnInit {
  readonly mailReached = output<void>();

  private readonly element = inject<ElementRef<HTMLElement>>(ElementRef).nativeElement;
  private readonly destroyRef = inject(DestroyRef);

  ngOnInit(): void {
    const observer = new IntersectionObserver((entries) => {
      if (entries.some((entry) => entry.isIntersecting)) {
        this.mailReached.emit();
      }
    });
    observer.observe(this.element);
    this.destroyRef.onDestroy(() => observer.disconnect());
  }
}
