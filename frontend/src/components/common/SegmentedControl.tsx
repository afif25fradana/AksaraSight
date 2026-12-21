import React, { useCallback, useLayoutEffect, useRef, useState } from 'react';

export interface SegmentedControlOption<T extends string | number> {
  value: T;
  label: React.ReactNode;
  ariaLabel?: string;
  id?: string;
  ariaControls?: string;
  disabled?: boolean;
}

export interface SegmentedControlProps<T extends string | number> {
  options: ReadonlyArray<SegmentedControlOption<T>>;
  value: T;
  onChange: (value: T) => void;
  ariaLabel: string;
  role?: 'group' | 'tablist' | 'radiogroup';
  size?: 'sm' | 'md';
  trackVariant?: 'elevated' | 'base';
  wrap?: boolean;
  disabled?: boolean;
  className?: string;
  buttonClassName?: string;
}

interface IndicatorGeometry {
  left: number;
  top: number;
  width: number;
  height: number;
  animate: boolean;
}

export function SegmentedControl<T extends string | number>({
  options,
  value,
  onChange,
  ariaLabel,
  role = 'group',
  size = 'md',
  trackVariant = 'elevated',
  wrap = false,
  disabled = false,
  className = '',
  buttonClassName = '',
}: SegmentedControlProps<T>): React.ReactElement {
  const containerRef = useRef<HTMLDivElement>(null);
  const buttonRefs = useRef<(HTMLButtonElement | null)[]>([]);
  const hasMeasuredRef = useRef(false);
  const prevValueRef = useRef<T>(value);
  const [indicator, setIndicator] = useState<IndicatorGeometry | null>(null);

  const activeIndex = options.findIndex((opt) => opt.value === value);
  const activeIndexRef = useRef(activeIndex);

  const measure = useCallback((allowAnimate: boolean) => {
    const idx = activeIndexRef.current;
    const activeButton = idx >= 0 ? buttonRefs.current[idx] : null;
    if (!activeButton || activeButton.offsetWidth === 0) {
      setIndicator(null);
      return;
    }

    const nextLeft = activeButton.offsetLeft;
    const nextTop = activeButton.offsetTop;
    const nextWidth = activeButton.offsetWidth;
    const nextHeight = activeButton.offsetHeight;
    const nextAnimate = allowAnimate && hasMeasuredRef.current;
    hasMeasuredRef.current = true;

    setIndicator((prev) => {
      if (
        prev &&
        prev.left === nextLeft &&
        prev.top === nextTop &&
        prev.width === nextWidth &&
        prev.height === nextHeight
      ) {
        return prev;
      }
      return {
        left: nextLeft,
        top: nextTop,
        width: nextWidth,
        height: nextHeight,
        animate: nextAnimate,
      };
    });
  }, []);

  useLayoutEffect(() => {
    activeIndexRef.current = activeIndex;
    const valueChanged = prevValueRef.current !== value;
    prevValueRef.current = value;
    measure(valueChanged);
  }, [activeIndex, value, options.length, size, wrap, measure]);

  useLayoutEffect(() => {
    if (typeof ResizeObserver === 'undefined' || !containerRef.current) {
      return undefined;
    }

    const observer = new ResizeObserver(() => {
      measure(false);
    });
    observer.observe(containerRef.current);

    return () => {
      observer.disconnect();
    };
  }, [measure]);

  const handleKeyDown = (e: React.KeyboardEvent<HTMLButtonElement>, currentIndex: number) => {
    if ((role !== 'tablist' && role !== 'radiogroup') || options.length === 0) return;

    const enabledIndices = options
      .map((opt, idx) => (!disabled && !opt.disabled ? idx : -1))
      .filter((idx) => idx !== -1);
    if (enabledIndices.length === 0) return;

    const currentEnabledPos = enabledIndices.indexOf(currentIndex);
    const pos = currentEnabledPos === -1 ? 0 : currentEnabledPos;
    const isRadioGroup = role === 'radiogroup';
    let nextIndex = -1;

    if (e.key === 'ArrowRight' || (isRadioGroup && e.key === 'ArrowDown')) {
      e.preventDefault();
      nextIndex = enabledIndices[(pos + 1) % enabledIndices.length];
    } else if (e.key === 'ArrowLeft' || (isRadioGroup && e.key === 'ArrowUp')) {
      e.preventDefault();
      nextIndex = enabledIndices[(pos - 1 + enabledIndices.length) % enabledIndices.length];
    } else if (e.key === 'Home') {
      e.preventDefault();
      nextIndex = enabledIndices[0];
    } else if (e.key === 'End') {
      e.preventDefault();
      nextIndex = enabledIndices[enabledIndices.length - 1];
    }

    if (nextIndex !== -1) {
      const nextOption = options[nextIndex];
      buttonRefs.current[nextIndex]?.focus();
      onChange(nextOption.value);
    }
  };

  const trackBgClass = trackVariant === 'base' ? 'bg-[#121212]' : 'bg-[#1E1E1E]';
  const sizeClass = size === 'sm' ? 'h-7 px-2.5 text-xs' : 'h-8 px-3 text-[12.5px]';

  return (
    <div
      ref={containerRef}
      role={role}
      aria-label={ariaLabel}
      className={`relative inline-flex ${wrap ? 'flex-wrap ' : ''}items-center p-0.5 rounded-lg border border-white/[0.06] gap-0.5 shadow-recessed ${trackBgClass} ${className}`.trim()}
    >
      {indicator && indicator.width > 0 && (
        <span
          aria-hidden="true"
          data-segmented-indicator=""
          style={{
            width: `${indicator.width}px`,
            height: `${indicator.height}px`,
            transform: `translate3d(${indicator.left}px, ${indicator.top}px, 0)`,
          }}
          className={`pointer-events-none absolute left-0 top-0 rounded-md bg-white/[0.10] shadow-pill ${
            indicator.animate
              ? 'transition-[transform,width,height] duration-[190ms] ease-tactile motion-reduce:transition-none'
              : 'transition-none'
          }`}
        />
      )}

      {options.map((opt, idx) => {
        const isSelected = opt.value === value;
        const isOptionDisabled = disabled || Boolean(opt.disabled);
        const isTab = role === 'tablist';
        const isRadioGroup = role === 'radiogroup';
        const itemRole = isTab ? 'tab' : isRadioGroup ? 'radio' : undefined;
        const itemTabIndex = isTab
          ? isSelected
            ? 0
            : -1
          : isRadioGroup
            ? isSelected || (activeIndex === -1 && idx === 0)
              ? 0
              : -1
            : undefined;

        return (
          <button
            key={String(opt.value)}
            ref={(el) => {
              buttonRefs.current[idx] = el;
            }}
            id={opt.id}
            type="button"
            role={itemRole}
            aria-selected={isTab ? isSelected : undefined}
            aria-checked={isRadioGroup ? isSelected : undefined}
            aria-pressed={!isTab && !isRadioGroup ? isSelected : undefined}
            aria-label={opt.ariaLabel}
            aria-controls={isTab ? opt.ariaControls : undefined}
            tabIndex={itemTabIndex}
            disabled={isOptionDisabled}
            onClick={() => onChange(opt.value)}
            onKeyDown={isTab || isRadioGroup ? (e) => handleKeyDown(e, idx) : undefined}
            className={`relative z-10 rounded-md font-medium inline-flex items-center justify-center gap-1.5 whitespace-nowrap cursor-pointer disabled:opacity-45 disabled:cursor-not-allowed transition-colors focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#3B82F6]/60 ${sizeClass} ${
              isSelected
                ? indicator
                  ? 'text-[#F3F3F3]'
                  : 'bg-white/[0.10] shadow-pill text-[#F3F3F3]'
                : 'text-white/55 hover:text-white/90'
            } ${buttonClassName}`.trim()}
          >
            {opt.label}
          </button>
        );
      })}
    </div>
  );
}
