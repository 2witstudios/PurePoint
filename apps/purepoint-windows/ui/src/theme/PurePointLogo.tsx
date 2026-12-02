import logoDark from './assets/PurePointLogo-Dark.png';
import logoLight from './assets/PurePointLogo.png';
import './purePointLogo.css';

/** Follows the app theme unless the surrounding surface has a fixed appearance. */
export function PurePointLogo({
  size,
  label,
  appearance,
}: {
  size: number;
  label?: string;
  appearance?: 'light' | 'dark';
}) {
  const a11y = label === undefined ? { 'aria-hidden': true } : { role: 'img', 'aria-label': label };
  return (
    <span className="pure-point-logo" style={{ width: size, height: size }} {...a11y}>
      {appearance === undefined ? (
        <>
          <img className="pure-point-logo-dark" src={logoDark} width={size} height={size} alt="" />
          <img
            className="pure-point-logo-light"
            src={logoLight}
            width={size}
            height={size}
            alt=""
          />
        </>
      ) : (
        <img src={appearance === 'dark' ? logoDark : logoLight} width={size} height={size} alt="" />
      )}
    </span>
  );
}
